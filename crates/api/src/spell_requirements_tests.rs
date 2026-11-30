use super::*;

const AIR: i32 = 556;
const FIRE: i32 = 554;
const LAW: i32 = 563;
const AIR_BATTLESTAFF: i32 = 1397;
const STAFF_OF_AIR: i32 = 1381;
const IBAN_STAFF: i32 = 1409;

fn rune(id: i32, count: i32) -> SpellRune {
    SpellRune {
        alias: String::new(),
        id,
        name: format!("rune {id}"),
        count,
    }
}

/// Staves that supply one rune each: `(staff, rune, members item)`.
struct Staves(&'static [(i32, i32, bool)]);

impl StaffSupply for Staves {
    fn supply(&self, staff: i32, rune: i32) -> Supply {
        match self.0.iter().find(|row| row.0 == staff && row.1 == rune) {
            Some(row) if row.2 => Supply::MembersOnly,
            Some(_) => Supply::Free,
            None => Supply::None,
        }
    }
}

const STAVES: Staves = Staves(&[(STAFF_OF_AIR, AIR, false), (AIR_BATTLESTAFF, AIR, true)]);

struct Observed {
    magic: Option<i32>,
    world: Truth,
    pack: Option<Vec<(i32, i32)>>,
    right_hand: Option<Option<i32>>,
    worn: Option<Vec<i32>>,
}

impl Observed {
    fn caster() -> Self {
        Self {
            magic: Some(60),
            world: Truth::True,
            pack: Some(vec![(AIR, 3), (FIRE, 1), (LAW, 1)]),
            right_hand: Some(None),
            worn: Some(vec![]),
        }
    }
}

impl SpellObserver for Observed {
    fn magic_level(&self) -> Option<i32> {
        self.magic
    }
    fn members_world(&self) -> Truth {
        self.world
    }
    fn pack_count(&self, id: i32) -> Option<i32> {
        self.pack.as_ref().map(|pack| {
            pack.iter()
                .filter(|row| row.0 == id)
                .map(|row| row.1)
                .sum::<i32>()
        })
    }
    fn right_hand(&self) -> Option<Option<i32>> {
        self.right_hand
    }
    fn worn(&self, id: i32) -> Option<bool> {
        self.worn.as_ref().map(|worn| worn.contains(&id))
    }
}

fn varrock(runes: &[SpellRune]) -> SpellNeed<'_> {
    SpellNeed {
        level: 25,
        members: false,
        runes,
        worn: None,
    }
}

#[test]
fn a_free_spell_with_level_and_runes_is_met() {
    let runes = [rune(FIRE, 1), rune(AIR, 3), rune(LAW, 1)];
    assert_eq!(
        check(&varrock(&runes), &STAVES, &Observed::caster()),
        SpellCheck::Met
    );
}

#[test]
fn level_below_the_spells_is_unmet_and_names_both_levels() {
    let runes = [rune(FIRE, 1)];
    let mut caster = Observed::caster();
    caster.magic = Some(24);
    assert_eq!(
        check(&varrock(&runes), &STAVES, &caster),
        SpellCheck::Unmet(SpellUnmet::Level { needs: 25, has: 24 })
    );
}

#[test]
fn a_short_rune_is_unmet_with_the_held_count() {
    let runes = [rune(AIR, 4)];
    let verdict = check(&varrock(&runes), &STAVES, &Observed::caster());
    assert!(
        matches!(verdict, SpellCheck::Unmet(SpellUnmet::Runes { rune, held: 3 }) if rune.id == AIR),
        "{verdict:?}"
    );
}

#[test]
fn runes_in_several_pack_stacks_add_up() {
    let runes = [rune(AIR, 4)];
    let mut caster = Observed::caster();
    caster.pack = Some(vec![(AIR, 2), (AIR, 2)]);
    assert_eq!(check(&varrock(&runes), &STAVES, &caster), SpellCheck::Met);
}

#[test]
fn a_free_staff_in_the_right_hand_supplies_its_rune() {
    let runes = [rune(AIR, 3)];
    let mut caster = Observed::caster();
    caster.pack = Some(vec![]);
    caster.right_hand = Some(Some(STAFF_OF_AIR));
    assert_eq!(check(&varrock(&runes), &STAVES, &caster), SpellCheck::Met);
    // The staff does not supply a rune it does not name.
    let fire = [rune(FIRE, 1)];
    assert!(matches!(
        check(&varrock(&fire), &STAVES, &caster),
        SpellCheck::Unmet(SpellUnmet::Runes { .. })
    ));
}

#[test]
fn a_members_staff_supplies_nothing_on_a_free_world() {
    // magic.rs2:63-65: an air battlestaff with no air runes does not make a
    // cast ready on a free world.
    let runes = [rune(AIR, 3)];
    let mut caster = Observed::caster();
    caster.world = Truth::False;
    caster.pack = Some(vec![]);
    caster.right_hand = Some(Some(AIR_BATTLESTAFF));
    assert!(matches!(
        check(&varrock(&runes), &STAVES, &caster),
        SpellCheck::Unmet(SpellUnmet::Runes { held: 0, .. })
    ));
    caster.world = Truth::True;
    assert_eq!(check(&varrock(&runes), &STAVES, &caster), SpellCheck::Met);
}

#[test]
fn a_members_staff_on_a_world_of_unknown_type_decides_nothing() {
    let runes = [rune(AIR, 3)];
    let mut caster = Observed::caster();
    caster.world = Truth::Unknown;
    caster.pack = Some(vec![]);
    caster.right_hand = Some(Some(AIR_BATTLESTAFF));
    assert_eq!(
        check(&varrock(&runes), &STAVES, &caster),
        SpellCheck::Unobserved(Unobserved::Membership)
    );
    // The pack covering the rune settles it either way.
    caster.pack = Some(vec![(AIR, 3)]);
    assert_eq!(check(&varrock(&runes), &STAVES, &caster), SpellCheck::Met);
}

#[test]
fn a_staff_counts_only_in_the_right_hand() {
    let runes = [rune(AIR, 3)];
    let mut caster = Observed::caster();
    caster.pack = Some(vec![]);
    caster.right_hand = Some(None);
    caster.worn = Some(vec![STAFF_OF_AIR]);
    assert!(matches!(
        check(&varrock(&runes), &STAVES, &caster),
        SpellCheck::Unmet(SpellUnmet::Runes { .. })
    ));
}

#[test]
fn a_members_spell_needs_a_proved_members_world() {
    let runes = [rune(FIRE, 1)];
    let camelot = SpellNeed {
        level: 45,
        members: true,
        runes: &runes,
        worn: None,
    };
    let mut caster = Observed::caster();
    caster.world = Truth::False;
    assert_eq!(
        check(&camelot, &STAVES, &caster),
        SpellCheck::Unmet(SpellUnmet::MembersWorld)
    );
    // An unobserved world fact refuses rather than passes (review finding 3).
    caster.world = Truth::Unknown;
    assert_eq!(
        check(&camelot, &STAVES, &caster),
        SpellCheck::Unobserved(Unobserved::Membership)
    );
    caster.world = Truth::True;
    assert_eq!(check(&camelot, &STAVES, &caster), SpellCheck::Met);
}

fn members_spell(runes: &[SpellRune]) -> SpellNeed<'_> {
    SpellNeed {
        level: 45,
        members: true,
        runes,
        worn: None,
    }
}

#[test]
fn an_unknown_world_still_proves_every_other_requirement_unmet() {
    let runes = [rune(FIRE, 1), rune(LAW, 2)];
    let need = members_spell(&runes);
    let mut caster = Observed::caster();
    caster.world = Truth::Unknown;
    caster.magic = Some(44);
    assert_eq!(
        check(&need, &STAVES, &caster),
        SpellCheck::Unmet(SpellUnmet::Level { needs: 45, has: 44 })
    );
    caster.magic = Some(60);
    let verdict = check(&need, &STAVES, &caster);
    assert!(
        matches!(verdict, SpellCheck::Unmet(SpellUnmet::Runes { rune, held: 1 }) if rune.id == LAW),
        "{verdict:?}"
    );
    // An unobserved fact still waits: it is never read as unmet.
    caster.pack = None;
    assert_eq!(
        check(&need, &STAVES, &caster),
        SpellCheck::Unobserved(Unobserved::Pack)
    );
    // Every other requirement holds: only the world type is missing.
    caster.pack = Some(vec![(FIRE, 1), (LAW, 2)]);
    assert_eq!(
        check(&need, &STAVES, &caster),
        SpellCheck::Unobserved(Unobserved::Membership)
    );
}

#[test]
fn an_unknown_world_proves_a_missing_worn_item_unmet_for_a_members_spell() {
    let runes = [rune(FIRE, 1)];
    let mut need = members_spell(&runes);
    need.worn = Some(WornNeed {
        item_id: IBAN_STAFF,
        message: None,
    });
    let mut caster = Observed::caster();
    caster.world = Truth::Unknown;
    assert_eq!(
        check(&need, &STAVES, &caster),
        SpellCheck::Unmet(SpellUnmet::WornItem { message: None })
    );
    caster.worn = Some(vec![IBAN_STAFF]);
    assert_eq!(
        check(&need, &STAVES, &caster),
        SpellCheck::Unobserved(Unobserved::Membership)
    );
}

#[test]
fn counting_free_staves_drops_a_members_staff_when_the_world_is_unknown() {
    let runes = [rune(AIR, 3)];
    let mut caster = Observed::caster();
    caster.world = Truth::Unknown;
    caster.pack = Some(vec![]);
    caster.right_hand = Some(Some(AIR_BATTLESTAFF));
    // The plain check waits for the world type ...
    assert_eq!(
        check(&varrock(&runes), &STAVES, &caster),
        SpellCheck::Unobserved(Unobserved::Membership)
    );
    // ... the fallback counts no members staff, so the rune is short.
    assert!(matches!(
        check_counting_free_staves(&varrock(&runes), &STAVES, &caster),
        SpellCheck::Unmet(SpellUnmet::Runes { held: 0, .. })
    ));
    // A free staff still supplies its rune.
    caster.right_hand = Some(Some(STAFF_OF_AIR));
    assert_eq!(
        check_counting_free_staves(&varrock(&runes), &STAVES, &caster),
        SpellCheck::Met
    );
    // A known world is never second-guessed.
    caster.right_hand = Some(Some(AIR_BATTLESTAFF));
    caster.world = Truth::True;
    assert_eq!(
        check_counting_free_staves(&varrock(&runes), &STAVES, &caster),
        SpellCheck::Met
    );
    // A members spell whose other requirements hold stays undecided.
    caster.world = Truth::Unknown;
    caster.pack = Some(vec![(FIRE, 1)]);
    let fire = [rune(FIRE, 1)];
    assert_eq!(
        check_counting_free_staves(&members_spell(&fire), &STAVES, &caster),
        SpellCheck::Unobserved(Unobserved::Membership)
    );
}

/// The compat rule on an unknown world: a cast is refused only on a requirement
/// the core proves unmet. A members staff that may pay a rune proves nothing.
#[test]
fn an_unknown_world_with_a_members_staff_follows_the_three_way_rule() {
    let mut caster = Observed::caster();
    caster.world = Truth::Unknown;
    caster.right_hand = Some(Some(AIR_BATTLESTAFF));

    // (a) The runes are met without the members staff: met.
    let air = [rune(AIR, 3)];
    caster.pack = Some(vec![(AIR, 3)]);
    assert_eq!(check(&varrock(&air), &STAVES, &caster), SpellCheck::Met);

    // (b) The runes are met only when the members staff counts: the verdict
    // waits for the world type, and the caller does not refuse.
    caster.pack = Some(vec![]);
    assert_eq!(
        check(&varrock(&air), &STAVES, &caster),
        SpellCheck::Unobserved(Unobserved::Membership)
    );

    // (c) A rune is short even when the members staff counts: unmet, in either
    // order of the two runes.
    caster.pack = Some(vec![]);
    for runes in [[rune(AIR, 3), rune(FIRE, 1)], [rune(FIRE, 1), rune(AIR, 3)]] {
        let verdict = check(&varrock(&runes), &STAVES, &caster);
        assert!(
            matches!(verdict, SpellCheck::Unmet(SpellUnmet::Runes { rune, held: 0 }) if rune.id == FIRE),
            "{verdict:?}"
        );
    }
    // The same holds for a members spell: a proved unmet rune wins over the
    // wait for the world type.
    let both = [rune(AIR, 3), rune(FIRE, 1)];
    assert!(matches!(
        check(&members_spell(&both), &STAVES, &caster),
        SpellCheck::Unmet(SpellUnmet::Runes { .. })
    ));

    // The navigation fallback is stricter: it counts no members staff, so (b)
    // is unmet there.
    assert!(matches!(
        check_counting_free_staves(&varrock(&air), &STAVES, &caster),
        SpellCheck::Unmet(SpellUnmet::Runes { held: 0, .. })
    ));
}

#[test]
fn a_free_spell_does_not_need_the_world_fact() {
    let runes = [rune(FIRE, 1)];
    let mut caster = Observed::caster();
    caster.world = Truth::Unknown;
    assert_eq!(check(&varrock(&runes), &STAVES, &caster), SpellCheck::Met);
}

#[test]
fn a_worn_requirement_is_checked_in_any_slot() {
    // magic.rs2:46-49 (`inv_total(worn, ...)`): Iban Blast without Iban's staff.
    let runes = [rune(FIRE, 1)];
    let iban = SpellNeed {
        level: 50,
        members: false,
        runes: &runes,
        worn: Some(WornNeed {
            item_id: IBAN_STAFF,
            message: Some("You need to be wielding Iban's staff."),
        }),
    };
    let mut caster = Observed::caster();
    assert_eq!(
        check(&iban, &STAVES, &caster),
        SpellCheck::Unmet(SpellUnmet::WornItem {
            message: Some("You need to be wielding Iban's staff.")
        })
    );
    caster.worn = Some(vec![IBAN_STAFF]);
    assert_eq!(check(&iban, &STAVES, &caster), SpellCheck::Met);
    // An alias the cache does not resolve can never be met.
    let missing = SpellNeed {
        worn: Some(WornNeed {
            item_id: -1,
            message: None,
        }),
        ..iban
    };
    assert!(matches!(
        check(&missing, &STAVES, &caster),
        SpellCheck::Unmet(SpellUnmet::WornItem { .. })
    ));
}

#[test]
fn every_unobserved_fact_waits_and_none_reads_as_met() {
    let runes = [rune(AIR, 3)];
    let need = SpellNeed {
        worn: Some(WornNeed {
            item_id: IBAN_STAFF,
            message: None,
        }),
        ..varrock(&runes)
    };
    let mut caster = Observed::caster();
    caster.magic = None;
    assert_eq!(
        check(&need, &STAVES, &caster),
        SpellCheck::Unobserved(Unobserved::Stats)
    );
    let mut caster = Observed::caster();
    caster.right_hand = None;
    assert_eq!(
        check(&need, &STAVES, &caster),
        SpellCheck::Unobserved(Unobserved::Worn)
    );
    let mut caster = Observed::caster();
    caster.pack = None;
    assert_eq!(
        check(&need, &STAVES, &caster),
        SpellCheck::Unobserved(Unobserved::Pack)
    );
    let mut caster = Observed::caster();
    caster.worn = None;
    assert_eq!(
        check(&need, &STAVES, &caster),
        SpellCheck::Unobserved(Unobserved::Worn)
    );
}

#[test]
fn unmet_reasons_read_like_the_content_refusals() {
    let rune = rune(AIR, 4);
    assert_eq!(
        SpellUnmet::Level { needs: 25, has: 24 }.to_string(),
        "needs Magic level 25, the account has 24"
    );
    assert_eq!(
        SpellUnmet::Runes {
            rune: &rune,
            held: 3
        }
        .to_string(),
        "needs 4 rune 556, the pack holds 3"
    );
    assert_eq!(
        SpellUnmet::WornItem {
            message: Some("wear it")
        }
        .to_string(),
        "wear it"
    );
}
