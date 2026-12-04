//! `BankTeleport` decisions over the selected content and a synthetic posted scene.
//!
//! The live case runs with `bankTeleport: 'Off'`, so none of these decisions is reached there. The
//! ways each can go wrong, listed before the code they cover:
//!
//! - spec: a rune count, Magic level, landing level, members flag or quest gate that differs from
//!   upstream's `SPELL_TELEPORTS`; a spell the content lacks answered with a made-up spec; a
//!   lookup that is case-sensitive or that finds a name upstream has no spell for;
//! - `unlocked`: Magic below the level, a quest that is not `complete`, an unposted quest tab
//!   read as complete, an unposted Magic stat read as level 0 instead of failing;
//! - `stock`: withdrawing with the supplies split across pack and bank short, with fewer free
//!   slots than new stacks, for a spell that is locked or is `Off`;
//! - `cast`: casting within 40 tiles of the landing, short of runes, from above wilderness level
//!   20 without the exit, walking out of anywhere but the surface wilderness, or not walking out
//!   when asked, and walking out with teleports on;
//! - `depart`: closing the bank when a spell is affordable (it must refuse its route instead),
//!   refusing when none is (it must close), counting runes the card still needs, miscounting free
//!   slots, or deciding with no tile, no Magic stat or no keep list.

use super::*;
use crate::compat::walk::tests::reset;
use crate::scene::observed::{QuestStatusRow, Skill, Skills, Tile as PostedTile};
use crate::scene::task_clock::InstantTaskClock;
use client::io::ClientRevision;

const LUMBRIDGE: WorldTile = WorldTile {
    x: 3222,
    z: 3218,
    level: 0,
};
const FALADOR: WorldTile = WorldTile {
    x: 2965,
    z: 3378,
    level: 0,
};
const ROUTE_REFUSED: &str =
    "refuse policy.allowTeleportIds: the host router has no teleport id filter";

/// The wilderness level as `wilderness.ts:42-47` computes it: x 2944-3391, the surface strip
/// from z 3520, `(z - 3520) / 8 + 1`.
#[derive(Debug)]
struct Wilderness;

impl WildernessLevels for Wilderness {
    fn level(&self, tile: WorldTile) -> i32 {
        if (2944..=3391).contains(&tile.x) && (0..=3).contains(&tile.level) && tile.z >= 3520 {
            (tile.z - 3520) / 8 + 1
        } else {
            0
        }
    }
}

/// The selected content of `revision`, with the wilderness rules.
fn select(revision: ClientRevision) {
    crate::scene::selected_data::configure(Some(
        api::game_data::for_revision(revision).expect("selected game data"),
    ));
    configure(Arc::new(Wilderness));
}

type Held = [(&'static str, i32)];

/// A synthetic account: a 99 Magic mage in Lumbridge with an empty 28-slot pack and bank and a
/// loaded, empty quest tab.
struct World {
    here: Option<WorldTile>,
    magic: Option<i32>,
    inv: Vec<(&'static str, i32)>,
    bank: Vec<(&'static str, i32)>,
    quests: Option<Vec<(&'static str, &'static str)>>,
}

impl World {
    fn new() -> Self {
        Self {
            here: Some(LUMBRIDGE),
            magic: Some(99),
            inv: Vec::new(),
            bank: Vec::new(),
            quests: Some(Vec::new()),
        }
    }

    fn at(mut self, here: WorldTile) -> Self {
        self.here = Some(here);
        self
    }

    fn magic(mut self, level: i32) -> Self {
        self.magic = Some(level);
        self
    }

    fn inv(mut self, rows: &Held) -> Self {
        self.inv.extend_from_slice(rows);
        self
    }

    fn bank(mut self, rows: &Held) -> Self {
        self.bank.extend_from_slice(rows);
        self
    }

    fn quests(mut self, rows: &[(&'static str, &'static str)]) -> Self {
        self.quests = Some(rows.to_vec());
        self
    }

    fn post(&self) {
        let rows = |held: &Held| -> Vec<ItemRow> {
            held.iter()
                .zip(0..)
                .map(|(&(name, count), slot)| ItemRow {
                    id: 1,
                    count,
                    name: Some(name.into()),
                    slot: Some(slot),
                    ..ItemRow::default()
                })
                .collect()
        };
        reset();
        observed::post(1, |post| {
            post.session(true).inv_size(28);
            if let Some(here) = self.here {
                post.here(PostedTile {
                    x: here.x,
                    z: here.z,
                    level: here.level,
                });
            }
            if let Some(level) = self.magic {
                post.stats(Skills {
                    magic: Some(Skill {
                        xp: 0,
                        base: level,
                        effective: level,
                    }),
                    ..Skills::default()
                });
            }
            post.inv(rows(&self.inv)).bank(rows(&self.bank));
            if let Some(quests) = &self.quests {
                post.quest_statuses(QuestTab::Bound(
                    quests
                        .iter()
                        .map(|&(name, status)| QuestStatusRow {
                            name: name.into(),
                            status: status.into(),
                            component_id: None,
                        })
                        .collect(),
                ));
            }
        });
    }
}

/// `F::begin` on a test context: what it decided and the ops it sent.
fn begin<F: Family>(args: serde_json::Value) -> (Begin<F>, Vec<InteractReq>) {
    let mut ops = Vec::new();
    let mut clock = InstantTaskClock::new();
    let decided = F::begin(
        serde_json::from_value(args).expect("arguments"),
        &mut Cx::test(&mut ops, &mut clock, None),
    );
    (decided, ops)
}

/// A decision as text: `run`, `done <value>` or `refuse <reason>`.
fn verdict<F: Family>(decided: Begin<F>) -> String {
    match decided {
        Begin::Run(_) => "run".into(),
        Begin::Done(out) => format!("done {}", Into::<Value>::into(out)),
        Begin::Refuse(reason) => format!("refuse {reason}"),
    }
}

fn stock(name: &str) -> String {
    verdict(begin::<Stock>(json!({ "name": name })).0)
}

fn cast(name: &str, leave: bool) -> String {
    verdict(begin::<Cast>(json!({ "name": name, "leaveDeepWilderness": leave })).0)
}

fn depart_args(to: WorldTile, keep: &Held) -> serde_json::Value {
    let keep: Vec<_> = keep
        .iter()
        .map(|&(item, count)| json!({ "item": item, "count": count }))
        .collect();
    json!({ "to": { "x": to.x, "z": to.z, "level": to.level }, "keep": keep })
}

fn depart(to: WorldTile, keep: &Held) -> String {
    verdict(begin::<Depart>(depart_args(to, keep)).0)
}

const VARROCK_RUNES: [(&str, i32); 3] = [("Fire rune", 1), ("Air rune", 3), ("Law rune", 1)];

/// A bank holding every rune a cast could need.
const RUNE_BANK: [(&str, i32); 5] = [
    ("Law rune", 10),
    ("Air rune", 100),
    ("Earth rune", 10),
    ("Water rune", 10),
    ("Fire rune", 10),
];

/// One `SPELL_TELEPORTS` row of `teleportCatalog.ts:50-137`.
struct Upstream {
    id: &'static str,
    label: &'static str,
    to: WorldTile,
    members: bool,
    magic: i32,
    runes: &'static Held,
    quest: Option<&'static str>,
}

const fn at(x: i32, z: i32, level: i32) -> WorldTile {
    WorldTile { x, z, level }
}

const UPSTREAM: [Upstream; 7] = [
    Upstream {
        id: "varrock",
        label: "Varrock teleport",
        to: at(3213, 3424, 0),
        members: false,
        magic: 25,
        runes: &VARROCK_RUNES,
        quest: None,
    },
    Upstream {
        id: "lumbridge",
        label: "Lumbridge teleport",
        to: at(3221, 3218, 0),
        members: false,
        magic: 31,
        runes: &[("Earth rune", 1), ("Air rune", 3), ("Law rune", 1)],
        quest: None,
    },
    Upstream {
        id: "falador",
        label: "Falador teleport",
        to: at(2965, 3378, 0),
        members: false,
        magic: 37,
        runes: &[("Water rune", 1), ("Air rune", 3), ("Law rune", 1)],
        quest: None,
    },
    Upstream {
        id: "camelot",
        label: "Camelot teleport",
        to: at(2757, 3478, 0),
        members: true,
        magic: 45,
        runes: &[("Air rune", 5), ("Law rune", 1)],
        quest: None,
    },
    Upstream {
        id: "ardougne",
        label: "Ardougne teleport",
        to: at(2661, 3301, 0),
        members: true,
        magic: 51,
        runes: &[("Water rune", 2), ("Law rune", 2)],
        quest: Some("Plague City"),
    },
    Upstream {
        id: "watchtower",
        label: "Watchtower teleport",
        to: at(2933, 4713, 2),
        members: true,
        magic: 58,
        runes: &[("Earth rune", 2), ("Law rune", 2)],
        quest: Some("Watch Tower"),
    },
    Upstream {
        id: "trollheim",
        label: "Trollheim teleport",
        to: at(2890, 3679, 0),
        members: true,
        magic: 61,
        runes: &[("Fire rune", 2), ("Law rune", 2)],
        quest: Some("Eadgar's Ruse"),
    },
];

#[test]
fn spec_follows_upstream_catalog_on_the_content_it_targets() {
    if !api::test_support::game_data_available() {
        return;
    }
    for revision in [ClientRevision::R274, ClientRevision::R289] {
        select(revision);
        for row in &UPSTREAM {
            // The lookup lowercases the name, as `name.toLowerCase()` does.
            let found = with_spell(&row.id.to_uppercase(), |spell| {
                let runes: Vec<_> = spell.needs().collect();
                assert_eq!(spell.id(), row.id, "{revision:?}");
                assert_eq!(
                    format!("{} teleport", spell.name()),
                    row.label,
                    "{revision:?}"
                );
                assert_eq!(spell.source(), format!("magic_spell_teleport_{}", row.id));
                assert_eq!(spell.to(), row.to, "{} on {revision:?}", row.id);
                assert_eq!(spell.members(), row.members, "{} on {revision:?}", row.id);
                assert_eq!(spell.level(), row.magic, "{} on {revision:?}", row.id);
                assert_eq!(runes, row.runes, "{} on {revision:?}", row.id);
                assert_eq!(spell.quest(), row.quest, "{} on {revision:?}", row.id);
            });
            assert!(
                matches!(found, Ok(Some(()))),
                "{} is in the {revision:?} content",
                row.id
            );
        }
    }
}

#[test]
fn a_catalog_spell_the_content_lacks_has_no_spec() {
    let path_377 = format!(
        "{}/../api/data/game-data/377.json",
        env!("CARGO_MANIFEST_DIR")
    );
    if !api::test_support::game_data_available()
        || api::test_support::local_asset_path_377(
            "",
            &path_377,
            "revision 377 game data for BankTeleport spec test",
        )
        .is_none()
        || matches!(
            api::game_data::for_revision(ClientRevision::R377),
            Err(api::game_data::GameDataError::LocalDataUnavailable)
        )
    {
        return;
    }
    // Revision 377's spellbook has no Trollheim row; upstream's static catalog does.
    select(ClientRevision::R377);
    assert!(matches!(with_spell("trollheim", |_| ()), Ok(None)));
    assert!(matches!(with_spell("watchtower", |_| ()), Ok(Some(()))));
}

#[test]
fn names_outside_the_catalog_are_not_spells_and_need_no_content() {
    crate::scene::selected_data::configure(None);
    for name in ["Off", "", "home", "varrock teleport", "Lumbridge "] {
        assert!(
            matches!(with_spell(name, |_| ()), Ok(None)),
            "{name:?} is not a catalog id"
        );
    }
    // A catalog spell with no content selected is an error, not an absent spell.
    assert!(with_spell("Varrock", |_| ()).is_err());
}

/// `BankTeleport.unlocked(name)`: `Err` when Magic is not posted, `Ok(None)` for no such spell.
fn unlocked_by(name: &str) -> Result<Option<bool>, &'static str> {
    match with_spell(name, |spell| observed::with(|scene| unlocked(scene, spell)))? {
        None => Ok(None),
        Some(Ok(open)) => Ok(Some(open)),
        Some(Err(MagicUnposted)) => Err("no magic"),
    }
}

#[test]
fn unlocked_needs_the_magic_level_and_a_complete_quest() {
    if !api::test_support::game_data_available() {
        return;
    }
    select(ClientRevision::R289);
    World::new().magic(24).post();
    assert_eq!(unlocked_by("Varrock"), Ok(Some(false)));
    World::new().magic(25).post();
    assert_eq!(unlocked_by("Varrock"), Ok(Some(true)));
    // Members is not checked: Camelot is unlocked by level alone, as upstream.
    World::new().magic(45).post();
    assert_eq!(unlocked_by("Camelot"), Ok(Some(true)));

    // Ardougne needs Magic 51 and Plague City complete.
    let cases: [(&[(&str, &str)], bool); 5] = [
        (&[], false),
        (&[("Plague City", "started")], false),
        (&[("Plague City", "complete")], true),
        (&[("plague city", "complete")], true),
        (&[("Watch Tower", "complete")], false),
    ];
    for (quests, open) in cases {
        World::new().magic(60).quests(quests).post();
        assert_eq!(unlocked_by("Ardougne"), Ok(Some(open)), "{quests:?}");
    }
    World::new()
        .magic(50)
        .quests(&[("Plague City", "complete")])
        .post();
    assert_eq!(unlocked_by("Ardougne"), Ok(Some(false)));
}

#[test]
fn an_unposted_quest_tab_is_not_complete() {
    if !api::test_support::game_data_available() {
        return;
    }
    select(ClientRevision::R289);
    let mut world = World::new().magic(70);
    world.quests = None;
    world.post();
    assert_eq!(unlocked_by("Trollheim"), Ok(Some(false)));
}

#[test]
fn an_unposted_magic_stat_is_an_error_not_level_zero() {
    if !api::test_support::game_data_available() {
        return;
    }
    select(ClientRevision::R289);
    let mut world = World::new();
    world.magic = None;
    world.post();
    assert_eq!(unlocked_by("Varrock"), Err("no magic"));
    assert_eq!(stock("Varrock"), "refuse Skills.effective");
    assert_eq!(cast("Varrock", false), "refuse Skills.effective");
    // `Off` never reads a stat.
    assert_eq!(unlocked_by("Off"), Ok(None));
    assert_eq!(cast("Off", false), "done false");
}

#[test]
fn stock_withdraws_only_when_one_cast_is_stockable() {
    if !api::test_support::game_data_available() {
        return;
    }
    select(ClientRevision::R289);
    assert_eq!(stock("Off"), "done null");
    // Pack and bank together cover Varrock's runes, and the three new stacks fit.
    World::new().bank(&VARROCK_RUNES).post();
    assert_eq!(stock("Varrock"), "run");
    World::new()
        .inv(&[("Air rune", 3)])
        .bank(&[("Fire rune", 1), ("Law rune", 1)])
        .post();
    assert_eq!(stock("varrock"), "run");
    // One Air rune short across pack and bank.
    World::new()
        .inv(&[("Air rune", 1)])
        .bank(&[("Air rune", 1), ("Fire rune", 1), ("Law rune", 1)])
        .post();
    assert_eq!(stock("Varrock"), "done null");
    // Magic below the spell's level.
    World::new().magic(24).bank(&VARROCK_RUNES).post();
    assert_eq!(stock("Varrock"), "done null");
    // Ardougne's quest is not done.
    World::new()
        .bank(&[("Water rune", 2), ("Law rune", 2)])
        .post();
    assert_eq!(stock("Ardougne"), "done null");
}

#[test]
fn stock_needs_a_free_slot_per_new_stack() {
    if !api::test_support::game_data_available() {
        return;
    }
    select(ClientRevision::R289);
    let junk = [("Logs", 1); 26];
    // Two free slots for Varrock's three new stacks.
    World::new().inv(&junk).bank(&VARROCK_RUNES).post();
    assert_eq!(stock("Varrock"), "done null");
    // A rune already carried is not a new stack: two stacks fit two slots.
    World::new()
        .inv(&junk[..25])
        .inv(&[("Fire rune", 1)])
        .bank(&VARROCK_RUNES)
        .post();
    assert_eq!(stock("Varrock"), "run");
}

#[test]
fn cast_checks_before_it_touches_the_spellbook() {
    if !api::test_support::game_data_available() {
        return;
    }
    select(ClientRevision::R289);
    assert_eq!(cast("Off", false), "done false");
    World::new().inv(&VARROCK_RUNES).post();
    assert_eq!(cast("Nowhere", false), "done false");
    assert_eq!(cast("Varrock", false), "run");

    // No tile; Magic below the level.
    let mut lost = World::new().inv(&VARROCK_RUNES);
    lost.here = None;
    lost.post();
    assert_eq!(cast("Varrock", false), "done false");
    World::new().magic(24).inv(&VARROCK_RUNES).post();
    assert_eq!(cast("Varrock", false), "done false");

    // Within 40 tiles of the landing on its level is too close; another level is not.
    for (here, want) in [
        (at(3213 + 39, 3424, 0), "done false"),
        (at(3213 + 40, 3424, 0), "run"),
        (at(3213, 3424, 1), "run"),
    ] {
        World::new().at(here).inv(&VARROCK_RUNES).post();
        assert_eq!(cast("Varrock", false), want, "{here:?}");
    }

    // One rune short in the pack; the bank does not count.
    World::new()
        .inv(&[("Fire rune", 1), ("Air rune", 2), ("Law rune", 1)])
        .bank(&RUNE_BANK)
        .post();
    assert_eq!(cast("Varrock", false), "done false");
}

#[test]
fn cast_above_wilderness_level_20_leaves_only_the_deep_surface_strip_when_asked() {
    if !api::test_support::game_data_available() {
        return;
    }
    select(ClientRevision::R289);
    // Level 20 is the last level a cast works from: z 3520 + 8 * 19 + 7 = 3679.
    let cases = [
        (at(3100, 3679, 0), false, "run"),
        // Level 21 and deeper does not cast, with or without the exit...
        (at(3100, 3680, 0), false, "done false"),
        // ...and the exit is only taken on the surface rows below z 4000 on level 0.
        (at(3100, 4000, 0), true, "done false"),
        (at(3100, 3800, 1), true, "done false"),
        (at(3100, 3999, 0), true, "run"),
    ];
    for (here, leave, want) in cases {
        World::new().at(here).inv(&VARROCK_RUNES).post();
        assert_eq!(cast("Varrock", leave), want, "{here:?} leave {leave}");
    }
}

#[test]
fn the_deep_wilderness_exit_walks_to_row_3660_with_teleports_off() {
    if !api::test_support::game_data_available() {
        return;
    }
    select(ClientRevision::R289);
    World::new()
        .at(at(3100, 3800, 0))
        .inv(&VARROCK_RUNES)
        .post();
    let mut ops = Vec::new();
    let mut clock = InstantTaskClock::new();
    let mut cx = Cx::test(&mut ops, &mut clock, None);
    let Begin::Run(mut cast) = Cast::begin(
        serde_json::from_value(json!({ "name": "Varrock", "leaveDeepWilderness": true }))
            .expect("arguments"),
        &mut cx,
    ) else {
        panic!("the exit starts");
    };
    assert!(matches!(cast.step(&mut cx), Step::Wait));
    assert!(
        matches!(
            ops.as_slice(),
            [InteractReq::WalkNear {
                x: 3100,
                z: 3660,
                level: 0,
                radius: 3,
                allow_teleports: false,
                ..
            }]
        ),
        "{ops:?}"
    );
}

#[test]
fn depart_refuses_its_route_when_a_spell_is_affordable_and_closes_otherwise() {
    if !api::test_support::game_data_available() {
        return;
    }
    select(ClientRevision::R289);
    // Varrock is affordable from the bank: upstream would route, the host cannot.
    World::new().bank(&RUNE_BANK).post();
    assert_eq!(depart(FALADOR, &[]), ROUTE_REFUSED);

    // Bank has no Law rune; Magic below 25; no tile.
    World::new()
        .bank(&[("Air rune", 100), ("Fire rune", 10)])
        .post();
    assert_eq!(depart(FALADOR, &[]), "run");
    World::new().magic(24).bank(&RUNE_BANK).post();
    assert_eq!(depart(FALADOR, &[]), "run");
    let mut lost = World::new().bank(&RUNE_BANK);
    lost.here = None;
    lost.post();
    assert_eq!(depart(FALADOR, &[]), "run");

    // A destination within 12 tiles is walked; another floor is never that close.
    World::new().bank(&RUNE_BANK).post();
    assert_eq!(depart(at(LUMBRIDGE.x + 12, LUMBRIDGE.z, 0), &[]), "run");
    assert_eq!(
        depart(at(LUMBRIDGE.x + 13, LUMBRIDGE.z, 0), &[]),
        ROUTE_REFUSED
    );
    assert_eq!(depart(at(LUMBRIDGE.x, LUMBRIDGE.z, 1), &[]), ROUTE_REFUSED);
}

#[test]
fn depart_reserves_what_the_card_still_needs_and_counts_the_pack_toward_it() {
    if !api::test_support::game_data_available() {
        return;
    }
    select(ClientRevision::R289);
    let law = [("Law rune", 10)];
    // The card keeps all 10 Law runes and holds none: the bank's are spoken for, so no spell
    // (each needs a Law rune) is affordable.
    World::new().bank(&RUNE_BANK).post();
    assert_eq!(depart(FALADOR, &law), "run");
    // The pack already holds them: the bank's stay free.
    World::new().inv(&law).bank(&RUNE_BANK).post();
    assert_eq!(depart(FALADOR, &law), ROUTE_REFUSED);
    // Keeping 9 of 10 leaves exactly one for a Varrock cast.
    World::new().bank(&RUNE_BANK).post();
    assert_eq!(depart(FALADOR, &[("Law rune", 9)]), ROUTE_REFUSED);
    // Keep rows for other items add nothing; the same rune under another case does.
    assert_eq!(
        depart(FALADOR, &[("Law runes", 10), ("Coins", 10)]),
        ROUTE_REFUSED
    );
    assert_eq!(depart(FALADOR, &[("law RUNE", 10)]), "run");
}

#[test]
fn depart_needs_the_pack_room_the_cast_needs_and_a_castable_place() {
    if !api::test_support::game_data_available() {
        return;
    }
    select(ClientRevision::R289);
    let junk = [("Logs", 1); 28];
    // A full pack has no room for three new stacks.
    World::new().inv(&junk).bank(&RUNE_BANK).post();
    assert_eq!(depart(FALADOR, &[]), "run");
    // Carrying the runes already needs no room.
    World::new()
        .inv(&junk[..25])
        .inv(&VARROCK_RUNES)
        .bank(&RUNE_BANK)
        .post();
    assert_eq!(depart(FALADOR, &[]), ROUTE_REFUSED);
    // From wilderness level 36 no spell works, whatever the bank holds.
    World::new().at(at(3100, 3800, 0)).bank(&RUNE_BANK).post();
    assert_eq!(depart(FALADOR, &[]), "run");
}

#[test]
fn depart_cannot_decide_without_magic_or_a_keep_list() {
    if !api::test_support::game_data_available() {
        return;
    }
    select(ClientRevision::R289);
    let mut unposted = World::new().bank(&RUNE_BANK);
    unposted.magic = None;
    unposted.post();
    assert_eq!(depart(FALADOR, &[]), "refuse Skills.effective");

    let mut args = depart_args(FALADOR, &[]);
    args.as_object_mut().expect("object").remove("keep");
    World::new().bank(&RUNE_BANK).post();
    assert_eq!(
        verdict(begin::<Depart>(args.clone()).0),
        "refuse BankTeleport.depart: keep is not an array"
    );
    // The early returns come first: the missing list is not read.
    World::new().bank(&[("Air rune", 100)]).post();
    assert_eq!(verdict(begin::<Depart>(args).0), "run");
}
