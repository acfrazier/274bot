//! The one spell-requirement core: the content's own cast check
//! (`skill_magic/scripts/magic.rs2:12-51`, `check_spell_requirements` and
//! `staff_runes`) as a pure function over a spell's needs and a caster's
//! observation.
//!
//! The content refuses a cast in four ways, and this core decides each of them:
//!
//! 1. a members spell on a free world (`magic.rs2:14-19`). A world of unknown
//!    type decides nothing: the other requirements are still checked, and the
//!    verdict waits for the world type only when they all hold;
//! 2. a Magic level below the spell's (`:21-24`);
//! 3. a rune the pack does not hold in the needed count, after the wielded
//!    staff's supply (`:25-47` and `staff_runes`, `:56-87`). A staff stands in
//!    for a rune only in the right-hand slot, and never on a free world when
//!    the staff itself is a members item (`:63-65`);
//! 4. a worn item the spell requires, in any worn slot (`:46-49`).
//!
//! Every caster calls it through a thin adapter over its own observation: the
//! combat readiness checks, the Quester `cast` step, the compat
//! `Game.castOnLoc` / `castOnItem` / `teleport` machines and the navigation
//! traveller's spell-teleport press. A fact the caster has not observed is
//! reported as such ([`SpellCheck::Unobserved`]); it is never read as met, and
//! never read as unmet.
//!
//! The core allocates nothing: the verdict borrows from the spell it checked.

use crate::game_data::{SelectedGameData, SpellRune};
use crate::selected::Truth;
use std::fmt;

/// The right-hand equipment slot. A staff's rune supply counts only here
/// (`magic.rs2:61`, `^wearpos_rhand`).
pub const RIGHT_HAND_SLOT: i32 = 3;

/// A worn item a spell requires (`wornrequired`, `worn_reqmessage`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WornNeed<'a> {
    /// The required item's id, `-1` when its alias names no item of the
    /// selected cache (such a spell can never be cast).
    pub item_id: i32,
    /// The content's refusal message.
    pub message: Option<&'a str>,
}

/// What one cast needs.
#[derive(Debug, Clone, Copy)]
pub struct SpellNeed<'a> {
    /// Magic level required.
    pub level: i32,
    /// Members only.
    pub members: bool,
    /// Runes spent per cast, before any staff substitution.
    pub runes: &'a [SpellRune],
    /// A worn item the cast requires.
    pub worn: Option<WornNeed<'a>>,
}

/// How a wielded item supplies a rune.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Supply {
    /// The item does not supply the rune.
    None,
    /// The item supplies the rune on any world.
    Free,
    /// The item supplies the rune on a members world only (it is a members
    /// item: `magic.rs2:63-65`).
    MembersOnly,
}

/// The staff table the content's `magic_staff_table` generates.
pub trait StaffSupply {
    /// Whether `staff` supplies `rune` when wielded.
    fn supply(&self, staff: i32, rune: i32) -> Supply;
}

/// Whether the staff table's row for `staff` supplies `rune`.
fn staff_provides_rune(data: &SelectedGameData, staff: i32, rune: i32) -> bool {
    let Some(row) = data.staves().iter().find(|row| row.id == staff) else {
        return false;
    };
    row.runes.iter().any(|provided| provided.id == rune)
}

impl StaffSupply for SelectedGameData {
    fn supply(&self, staff: i32, rune: i32) -> Supply {
        let provides = staff_provides_rune(self, staff, rune);
        match self.item_by_id(staff) {
            Some(item) if provides && item.members => Supply::MembersOnly,
            Some(_) if provides => Supply::Free,
            _ => Supply::None,
        }
    }
}

/// No staff table: no staff stands in for a rune.
impl StaffSupply for () {
    fn supply(&self, _staff: i32, _rune: i32) -> Supply {
        Supply::None
    }
}

/// Whether `staff`, wielded in the right hand, stands in for `rune` on a world
/// of this type (`staff_runes`, `magic.rs2:56-87`). A members staff stands in
/// on a members world only; a world of unknown type proves nothing.
pub fn stands_in(
    staves: &(impl StaffSupply + ?Sized),
    staff: i32,
    rune: i32,
    world: Truth,
) -> bool {
    match staves.supply(staff, rune) {
        Supply::Free => true,
        Supply::MembersOnly => world == Truth::True,
        Supply::None => false,
    }
}

/// A caster's observation of itself. Each method answers `None` for a fact the
/// caster has not observed yet.
pub trait SpellObserver {
    /// The effective Magic level.
    fn magic_level(&self) -> Option<i32>;
    /// Whether the connected world is a members world.
    fn members_world(&self) -> Truth;
    /// The count of pack item `id` (0 for an observed pack without it).
    fn pack_count(&self, id: i32) -> Option<i32>;
    /// The right-hand item: `Some(None)` is an observed empty slot.
    fn right_hand(&self) -> Option<Option<i32>>;
    /// Whether item `id` is worn in any slot.
    fn worn(&self, id: i32) -> Option<bool>;
}

/// The fact a verdict waits for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unobserved {
    /// The Magic level.
    Stats,
    /// The pack.
    Pack,
    /// The worn items.
    Worn,
    /// The world type (a members spell, or a members staff's supply).
    Membership,
}

/// A requirement the content would refuse.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpellUnmet<'a> {
    /// A members spell on a free world.
    MembersWorld,
    /// The Magic level is too low.
    Level { needs: i32, has: i32 },
    /// The pack holds too few of one rune.
    Runes { rune: &'a SpellRune, held: i32 },
    /// The required item is not worn.
    WornItem { message: Option<&'a str> },
}

/// The core's verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpellCheck<'a> {
    /// Every requirement is met.
    Met,
    /// A requirement cannot be decided yet.
    Unobserved(Unobserved),
    /// A requirement is proved unmet.
    Unmet(SpellUnmet<'a>),
}

impl fmt::Display for SpellUnmet<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MembersWorld => f.write_str("a members spell on a free world"),
            Self::Level { needs, has } => {
                write!(f, "needs Magic level {needs}, the account has {has}")
            }
            Self::Runes { rune, held } => {
                if rune.name.is_empty() {
                    write!(
                        f,
                        "needs {} of item {}, the pack holds {held}",
                        rune.count, rune.id
                    )
                } else {
                    write!(
                        f,
                        "needs {} {}, the pack holds {held}",
                        rune.count, rune.name
                    )
                }
            }
            Self::WornItem { message } => {
                f.write_str(message.unwrap_or("needs an item the account does not wear"))
            }
        }
    }
}

/// The rune phase of [`check`]: the staff supply, then the pack, for every
/// required rune. `None` continues to the worn phase; `Some` is the verdict the
/// rune phase decided. A members staff on a world of unknown type that the pack
/// still covers sets the wait for the world type instead of deciding.
fn rune_verdict<'a>(
    runes: &'a [SpellRune],
    staves: &(impl StaffSupply + ?Sized),
    observer: &(impl SpellObserver + ?Sized),
    world: Truth,
) -> Option<SpellCheck<'a>> {
    if runes.is_empty() {
        return None;
    }
    let Some(right_hand) = observer.right_hand() else {
        return Some(SpellCheck::Unobserved(Unobserved::Worn));
    };
    let mut waits_for_world = false;
    for rune in runes {
        // The staff's supply, then the pack.
        let mut undecided = false;
        match right_hand.map_or(Supply::None, |staff| staves.supply(staff, rune.id)) {
            Supply::Free => continue,
            Supply::MembersOnly => match world {
                Truth::True => continue,
                Truth::Unknown => undecided = true,
                Truth::False => {}
            },
            Supply::None => {}
        }
        let Some(held) = observer.pack_count(rune.id) else {
            return Some(SpellCheck::Unobserved(Unobserved::Pack));
        };
        if held < rune.count {
            if undecided {
                waits_for_world = true;
                continue;
            }
            return Some(SpellCheck::Unmet(SpellUnmet::Runes { rune, held }));
        }
    }
    waits_for_world.then_some(SpellCheck::Unobserved(Unobserved::Membership))
}

/// The worn-item phase of [`check`]: `None` when the item is worn or absent,
/// the verdict otherwise.
fn worn_verdict<'a>(
    worn: WornNeed<'a>,
    observer: &(impl SpellObserver + ?Sized),
) -> Option<SpellCheck<'a>> {
    let unmet = SpellCheck::Unmet(SpellUnmet::WornItem {
        message: worn.message,
    });
    if worn.item_id < 0 {
        return Some(unmet);
    }
    match observer.worn(worn.item_id) {
        None => Some(SpellCheck::Unobserved(Unobserved::Worn)),
        Some(false) => Some(unmet),
        Some(true) => None,
    }
}

/// The rune and worn phases of [`check`]: the first verdict either decides,
/// or `None` when both hold or only wait on the world type. The bool reports
/// the wait for the world type that the rune phase may set.
fn later_phases<'a>(
    need: &SpellNeed<'a>,
    staves: &(impl StaffSupply + ?Sized),
    observer: &(impl SpellObserver + ?Sized),
    world: Truth,
) -> (Option<SpellCheck<'a>>, bool) {
    let mut waits_for_world = need.members && world == Truth::Unknown;
    if let Some(verdict) = rune_verdict(need.runes, staves, observer, world) {
        if verdict != SpellCheck::Unobserved(Unobserved::Membership) {
            return (Some(verdict), waits_for_world);
        }
        waits_for_world = true;
    }
    if let Some(worn) = need.worn {
        if let Some(verdict) = worn_verdict(worn, observer) {
            return (Some(verdict), waits_for_world);
        }
    }
    (None, waits_for_world)
}

/// Check one cast against the caster's observation, in the content's order.
pub fn check<'a>(
    need: &SpellNeed<'a>,
    staves: &(impl StaffSupply + ?Sized),
    observer: &(impl SpellObserver + ?Sized),
) -> SpellCheck<'a> {
    let world = observer.members_world();
    if need.members && world == Truth::False {
        return SpellCheck::Unmet(SpellUnmet::MembersWorld);
    }
    // A members spell on a world of unknown type decides nothing by itself:
    // every other requirement is still checked, and a proved unmet one wins.
    // Only when all of them hold does the verdict wait for the world type.
    let Some(magic) = observer.magic_level() else {
        return SpellCheck::Unobserved(Unobserved::Stats);
    };
    if magic < need.level {
        return SpellCheck::Unmet(SpellUnmet::Level {
            needs: need.level,
            has: magic,
        });
    }
    // A members staff on a world of unknown type may or may not pay a rune. That
    // rune is not decided yet. Every other requirement is still checked, and a
    // proved unmet one wins over the wait for the world type.
    let (verdict, waits_for_world) = later_phases(need, staves, observer, world);
    if let Some(verdict) = verdict {
        return verdict;
    }
    if waits_for_world {
        return SpellCheck::Unobserved(Unobserved::Membership);
    }
    SpellCheck::Met
}

/// A [`StaffSupply`] that counts no members staff.
struct FreeStaves<'a, S: ?Sized>(&'a S);

impl<S: StaffSupply + ?Sized> StaffSupply for FreeStaves<'_, S> {
    fn supply(&self, staff: i32, rune: i32) -> Supply {
        match self.0.supply(staff, rune) {
            Supply::MembersOnly => Supply::None,
            other => other,
        }
    }
}

/// [`check`] for a planner that must not act on a supply the content may
/// refuse. When the world type decides the verdict ([`Unobserved::Membership`]),
/// the check runs again counting no members staff, so the pack's runes decide.
/// A requirement unmet in that reading is returned as unmet, even when a members
/// world would count the staff. A members spell whose other requirements all
/// hold stays [`SpellCheck::Unobserved`] for the world type. Only the
/// navigation traveller's spell-teleport press calls this. The compat methods
/// call [`check`]: they refuse a cast only on a proved unmet requirement, and a
/// members staff that may pay a rune is not proof.
pub fn check_counting_free_staves<'a>(
    need: &SpellNeed<'a>,
    staves: &(impl StaffSupply + ?Sized),
    observer: &(impl SpellObserver + ?Sized),
) -> SpellCheck<'a> {
    match check(need, staves, observer) {
        SpellCheck::Unobserved(Unobserved::Membership) => {
            check(need, &FreeStaves(staves), observer)
        }
        verdict => verdict,
    }
}
