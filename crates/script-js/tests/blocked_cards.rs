//! v1 `meleeWeapons.js` / `PartnerTrade.js` name maps reach their Rust
//! helpers from a catalog-shaped card. Expected values are read off the frozen
//! `meleeWeapons.ts` / `PartnerTrade.ts`.

use script_js::{LoadIsolate, LoadShape};

#[path = "common/local_api_asset.rs"]
mod local_api_asset;
#[path = "common/local_game_data.rs"]
mod local_game_data;

#[test]
fn melee_weapon_274_respects_metal_gates_and_ties() {
    if !local_game_data::local_game_data_available(274) {
        return;
    }
    let src = r#"
import { bestMeleeWeapon } from '../../api/combat/meleeWeapons.js';
const weapons = ['Bronze scimitar', 'Iron sword', 'Steel dagger', 'Black sword',
    'Mithril sword', 'Adamant sword', 'Rune longsword', 'Rune scimitar', 'Dragon dagger(p)'];
const pick = (attack, preferStab = false) => bestMeleeWeapon(weapons, { attack, preferStab });
globalThis.__probe = [pick(0), pick(1), pick(5), pick(10), pick(20), pick(30),
    pick(39), pick(40), pick(59, true), pick(60)];
export default class T extends LoopingBot { async loop() {} }
"#;
    let iso = LoadIsolate::spawn_with_game_data(
        src.into(),
        LoadShape::CompatClass,
        vec![],
        api::game_data::for_revision(api::ClientRevision::R274).unwrap(),
    )
    .expect("274 melee card loads");
    let picks = iso.probe("globalThis.__probe").expect("weapon picks");
    iso.join();
    assert_eq!(
        picks,
        serde_json::json!([
            null,
            "Iron sword",
            "Steel dagger",
            "Black sword",
            "Mithril sword",
            "Adamant sword",
            "Adamant sword",
            "Rune scimitar",
            "Rune longsword",
            "Dragon dagger(p)"
        ])
    );
}

#[test]
fn bound_boost_potions_expose_dose_ladders_across_revisions() {
    use api::ClientRevision::{R274, R289, R377};
    let src = r#"
import { SUPER_SET, RANGING_POTION, EMPTY_VIAL } from '../../api/combat/boostPotions.js';
globalThis.__probe = [EMPTY_VIAL, ...[...SUPER_SET, RANGING_POTION].map(p => [p.flask, p.doses])];
export default class T extends LoopingBot { async loop() {} }
"#;
    for (number, revision) in [(274, R274), (289, R289), (377, R377)] {
        let game_data = if revision == R377 {
            match api::game_data::for_revision(R377) {
                Ok(data) => data,
                Err(api::game_data::GameDataError::LocalDataUnavailable) => continue,
                Err(error) => panic!("377 game data load failed: {error}"),
            }
        } else {
            if !local_game_data::local_game_data_available(number) {
                continue;
            }
            api::game_data::for_revision(revision).unwrap()
        };
        let iso = LoadIsolate::spawn_with_game_data(
            src.into(),
            LoadShape::CompatClass,
            vec![],
            game_data,
        )
        .expect("bound potion card loads");
        let rows = iso.probe("globalThis.__probe").expect("potion exports");
        iso.join();
        assert_eq!(rows[0], "Vial", "{revision:?}");
        for (index, stem) in [
            "Super attack",
            "Super strength",
            "Super defence",
            "Ranging potion",
        ]
        .iter()
        .enumerate()
        {
            let doses = [4, 3, 2, 1].map(|n| format!("{stem}({n})"));
            assert_eq!(
                rows[index + 1],
                serde_json::json!([doses[1], doses]),
                "{revision:?}"
            );
        }
    }
}

#[test]
fn melee_weapon_and_partner_trade_exports_answer_from_rust() {
    if !crate::local_game_data::local_game_data_available(289) {
        return;
    }
    let src = r#"
import { bestMeleeWeapon, knownMeleeWeapon } from '../../api/combat/meleeWeapons.js';
import {
    DEFAULT_TRADE_RANGE, MULE_MODE_OPTIONS, namesMatch, parsePartnerList, isConfiguredPartner,
    countOfferByName, countOfferMatching, decideReceiverOfferScreen, decideGiverOfferScreen,
    parseMuleMode, muleGathererHandoffActive,
} from '../../api/trade/PartnerTrade.js';

const matching = countOfferMatching(
    [{ name: 'Raw shrimp', count: 3 }, { name: 'Logs', count: 4 }],
    name => name.toLowerCase().startsWith('raw ')
);
const emptyMatching = countOfferMatching([], () => true);
const mutableItems = [{ name: 'Raw shrimp', count: 3 }];
let appended = false;
const mutationCount = countOfferMatching(mutableItems, () => {
    if (!appended) {
        appended = true;
        mutableItems.push({ name: 'Raw salmon', count: 7 });
    }
    return true;
});
globalThis.__probe = {
    stab: bestMeleeWeapon(['Rune scimitar', 'Rune longsword'], { attack: 40, preferStab: true }),
    refused: bestMeleeWeapon(['Rune scimitar', 'Rune sword'], { attack: 40, preferStab: false, unusable: new Set(['Rune scimitar']) }),
    gated: bestMeleeWeapon(['Rune scimitar'], { attack: 1, preferStab: false }),
    known: knownMeleeWeapon(['Lobster', 'rune sword', 'Bronze scimitar']),
    range: DEFAULT_TRADE_RANGE,
    modes: MULE_MODE_OPTIONS,
    match: namesMatch(' Jive Maker', 'jive maker'),
    list: parsePartnerList(' Alice , ,bob'),
    partner: isConfiguredPartner('ALICE', ['Alice']),
    count: countOfferByName([{ name: 'Flax', count: 0 }, { name: 'flax', count: 4 }, { name: null, count: 2 }], 'FLAX'),
    decline: decideReceiverOfferScreen({ partnerHeader: 'Mallory', partners: ['Alice'], myOfferSlots: 0, theirProductCount: 1 }),
    accept: decideReceiverOfferScreen({ partnerHeader: 'alice', partners: ['Alice'], myOfferSlots: 0, theirProductCount: 1 }),
    giver: decideGiverOfferScreen(0),
    mode: parseMuleMode(' Mule '),
    handoff: muleGathererHandoffActive('gatherer', ['Alice'], false),
    matching,
    emptyMatching,
    mutationCount,
};
export default class T extends LoopingBot { async loop() {} }
"#;
    let iso = LoadIsolate::spawn_with_game_data(
        src.into(),
        LoadShape::CompatClass,
        vec![],
        api::game_data::for_revision(api::ClientRevision::R289).unwrap(),
    )
    .expect("card loads");
    let v = iso.probe("globalThis.__probe").expect("probe");
    assert_eq!(v["stab"], "Rune longsword");
    assert_eq!(v["refused"], "Rune sword");
    assert!(v["gated"].is_null());
    assert_eq!(v["known"], "Bronze scimitar");
    assert_eq!(v["range"], 2);
    assert_eq!(
        v["modes"],
        serde_json::json!(["Off", "Gatherer", "Mule", "Cooker", "Supplier"])
    );
    assert_eq!(v["match"], true);
    assert_eq!(v["list"], serde_json::json!(["Alice", "bob"]));
    assert_eq!(v["partner"], true);
    assert_eq!(v["count"], 5);
    assert_eq!(
        v["decline"],
        serde_json::json!({ "action": "decline", "reason": "not a configured partner (Mallory)" })
    );
    assert_eq!(v["accept"], serde_json::json!({ "action": "accept" }));
    assert_eq!(v["giver"], "offer");
    assert_eq!(v["mode"], "mule");
    assert_eq!(v["handoff"], true);
    assert_eq!(v["matching"], 3);
    assert_eq!(v["emptyMatching"], 0);
    assert_eq!(v["mutationCount"], 3);
    iso.join();
}
