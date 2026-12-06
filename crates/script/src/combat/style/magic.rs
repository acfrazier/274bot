//! Cast mechanics only; upkeep and safety remain in the shared planner.
use crate::combat::arbiter;
use crate::combat::frame::Frame;
use crate::combat::request::{ActorKind, ActorRef, CombatRequest};
use crate::combat::tables::{CombatTab, CombatTables};
use api::game_data::{AutocastControls, SelectedGameData, SpellFact};
use api::selected::Truth;
use api::snapshot::SnapshotView;
use api::spell_requirements::{check, stands_in, SpellCheck, SpellNeed, SpellObserver};

pub const CAST_TICKS: u16 = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CastMode {
    Autocast,
    Manual,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    Runes,
    Spell,
}

/// Spell-specific refusal never masquerades as rune exhaustion.
pub fn refusal(line: &str, spell: &SpellFact) -> Option<Refusal> {
    if line.starts_with("You do not have enough ") && line.contains("Runes to cast this spell") {
        Some(Refusal::Runes)
    } else if line.contains("Your Magic level is not high enough for this spell")
        || line.contains("This spell only affects skeletons, zombies, ghosts and shades")
        || line.contains("You have no charges left on the staff")
        || line.contains("You need to be on a members' server to use this spell")
        || spell
            .worn_reqmessage
            .as_deref()
            .is_some_and(|message| line == message)
    {
        Some(Refusal::Spell)
    } else {
        None
    }
}

pub(crate) fn resolve(
    request: &CombatRequest,
    tables: &CombatTables,
    rhand: Option<i32>,
) -> CastMode {
    if request.spells.is_none()
        && rhand
            .and_then(|id| tables.weapon_style(id))
            .is_some_and(|row| row.tab == Some(CombatTab::Staff))
    {
        CastMode::Autocast
    } else {
        CastMode::Manual
    }
}

pub(crate) fn spell_index(tables: &CombatTables, alias: &str) -> Option<u8> {
    let alias = if alias.eq_ignore_ascii_case("ibans_blast") {
        "iban_blast"
    } else {
        alias.trim()
    };
    tables
        .selected()
        .spells()
        .iter()
        .position(|spell| spell_matches_alias(spell, alias))
        .and_then(|index| u8::try_from(index).ok())
}

/// Whether the spell's source row, its bare row name, its spell command or its
/// display name is `alias`, ignoring ASCII case.
fn spell_matches_alias(spell: &SpellFact, alias: &str) -> bool {
    spell.source_row.eq_ignore_ascii_case(alias)
        || spell
            .source_row
            .strip_prefix("magic_spell_")
            .is_some_and(|row| row.eq_ignore_ascii_case(alias))
        || spell
            .spellcom
            .split_once(':')
            .is_some_and(|(_, com)| com.eq_ignore_ascii_case(alias))
        || spell.name.eq_ignore_ascii_case(alias)
}

/// Whether the active, visible staff tab reports this spell as selected.
/// The widget text is set by the content's `set_autocast_spell` script.
pub(crate) fn observed_autocast_spell_matches(
    snapshot: SnapshotView<'_>,
    controls: &AutocastControls,
    active_side_tab: i32,
    combat_tab_root: i32,
    spell: &SpellFact,
) -> bool {
    if active_side_tab != 0 || combat_tab_root != controls.staff_tab_root {
        return false;
    }

    let Some(tabs) = snapshot.side_tabs() else {
        return false;
    };
    for tab in tabs.value.iter() {
        if tab.index == 0
            && tab.available
            && tab.active
            && tab.visible
            && tab.root_component_id == controls.staff_tab_root
            && tab.widgets.iter().any(|widget| {
                widget.component_id == controls.spell_text_component
                    && widget.root_component_id == controls.staff_tab_root
                    && !widget.hidden
                    && widget.text.as_deref() == Some(spell.name.as_str())
            })
        {
            return true;
        }
    }
    false
}

/// The combat frame as the shared spell-requirement core's observation
/// ([`api::spell_requirements`]). `right_hand` is the staff the caller asks
/// about: the worn one, or the one a kit would wield.
pub(crate) struct FrameObserver<'a, 'f> {
    frame: &'a Frame<'f>,
    right_hand: Option<i32>,
}

impl<'a, 'f> FrameObserver<'a, 'f> {
    /// The account as it stands, wielding what it wields.
    pub(crate) fn worn(frame: &'a Frame<'f>) -> Self {
        Self {
            frame,
            right_hand: frame
                .equipment
                .iter()
                .find(|row| row.slot == api::spell_requirements::RIGHT_HAND_SLOT)
                .map(|row| row.def.id),
        }
    }

    /// The account as it would stand wielding `right_hand` in the right hand.
    pub(crate) fn wielding(frame: &'a Frame<'f>, right_hand: Option<i32>) -> Self {
        Self { frame, right_hand }
    }
}

impl SpellObserver for FrameObserver<'_, '_> {
    fn magic_level(&self) -> Option<i32> {
        Some(arbiter::stat(self.frame, 6).0)
    }

    fn members_world(&self) -> Truth {
        if self.frame.world.members {
            Truth::True
        } else {
            Truth::False
        }
    }

    fn pack_count(&self, id: i32) -> Option<i32> {
        Some(arbiter::count(self.frame, id))
    }

    fn right_hand(&self) -> Option<Option<i32>> {
        Some(self.right_hand)
    }

    fn worn(&self, id: i32) -> Option<bool> {
        Some(
            self.right_hand == Some(id)
                || self.frame.equipment.iter().any(|row| {
                    row.slot != api::spell_requirements::RIGHT_HAND_SLOT && row.def.id == id
                }),
        )
    }
}

pub(crate) fn staff_provides(tables: &CombatTables, rhand: i32, rune: i32, members: bool) -> bool {
    stands_in(
        tables.selected().as_ref(),
        rhand,
        rune,
        if members { Truth::True } else { Truth::False },
    )
}

pub(crate) fn applicable(
    spell: &SpellFact,
    frame: &Frame<'_>,
    tables: &CombatTables,
    target: Option<ActorRef>,
) -> bool {
    if spell.spellcom != "magic:crumble_undead" {
        return true;
    }
    target.is_some_and(|actor| npc_is_undead(frame, tables, actor))
}

/// Whether `actor` is an NPC in the frame whose content row is undead.
fn npc_is_undead(frame: &Frame<'_>, tables: &CombatTables, actor: ActorRef) -> bool {
    actor.kind == ActorKind::Npc
        && frame
            .npcs
            .iter()
            .find(|row| row.index == usize::from(actor.index))
            .and_then(|row| row.r#type)
            .and_then(|id| tables.npc(id as i32))
            .is_some_and(|row| row.undead == Some(1))
}

/// Whether the spell's requirements short of runes are met (members world,
/// Magic level, worn item) and its target rule allows it.
pub(crate) fn eligible(
    spell: &SpellFact,
    frame: &Frame<'_>,
    tables: &CombatTables,
    target: Option<ActorRef>,
) -> bool {
    let cast = tables.selected().combat_cast_spell(spell);
    let need = SpellNeed {
        runes: &[],
        ..cast.need()
    };
    spell.component_id >= 0
        && check(
            &need,
            tables.selected().as_ref(),
            &FrameObserver::worn(frame),
        ) == SpellCheck::Met
        && applicable(spell, frame, tables, target)
}

/// The number of the spell's runes the staff stands in for when the spell is
/// castable wielding `right_hand` (every requirement met, runes included);
/// `None` when it is not castable.
pub(crate) fn castable_wielding(
    spell: &SpellFact,
    frame: &Frame<'_>,
    tables: &CombatTables,
    target: Option<ActorRef>,
    right_hand: Option<i32>,
) -> Option<u32> {
    let cast = tables.selected().combat_cast_spell(spell);
    let observer = FrameObserver::wielding(frame, right_hand);
    if spell.component_id < 0
        || !applicable(spell, frame, tables, target)
        || check(&cast.need(), tables.selected().as_ref(), &observer) != SpellCheck::Met
    {
        return None;
    }
    let supplied = match right_hand {
        Some(staff) => cast
            .runes
            .iter()
            .filter(|rune| {
                stands_in(
                    tables.selected().as_ref(),
                    staff,
                    rune.id,
                    observer.members_world(),
                )
            })
            .count(),
        None => 0,
    };
    Some(supplied as u32)
}

pub(crate) fn castable(
    spell: &SpellFact,
    frame: &Frame<'_>,
    tables: &CombatTables,
    target: Option<ActorRef>,
) -> bool {
    castable_wielding(
        spell,
        frame,
        tables,
        target,
        FrameObserver::worn(frame).right_hand,
    )
    .is_some()
}

/// Whether the worn item the spell requires by alias is the one in the right hand.
fn worn_requirement_met(selected: &SelectedGameData, alias: &str, rhand: i32) -> bool {
    selected
        .item_by_alias(alias)
        .is_some_and(|item| Some(item.id) == (rhand >= 0).then_some(rhand))
}

/// Whether the selected spell can be cast on this exact NPC with observed
/// stats, equipment, world type and inventory. Unknown NPC applicability
/// fails closed for content-gated spells such as Crumble Undead.
pub(crate) fn castable_npc(
    spell: &SpellFact,
    frame: &Frame<'_>,
    selected: &SelectedGameData,
    npc_type: i32,
) -> bool {
    let rhand = frame
        .equipment
        .iter()
        .find(|row| row.slot == 3)
        .map_or(-1, |row| row.def.id);
    let applicable = spell.spellcom != "magic:crumble_undead"
        || selected
            .npc_name(npc_type)
            .is_some_and(|npc| npc.undead == Some(1));
    (!spell.members || frame.world.members)
        && spell.level <= arbiter::stat(frame, 6).0
        && spell.component_id >= 0
        && spell
            .wornrequired
            .as_ref()
            .is_none_or(|alias| worn_requirement_met(selected, alias, rhand))
        && applicable
        && spell.runes.iter().all(|rune| {
            staff_provides_selected(selected, rhand, rune.id, frame.world.members)
                || arbiter::count(frame, rune.id) >= rune.count
        })
}

/// Baseline for one non-staff-provided rune, used only as later cast evidence.
pub(crate) fn rune_count_npc(
    spell: &SpellFact,
    frame: &Frame<'_>,
    selected: &SelectedGameData,
) -> Option<(i32, i32)> {
    let rhand = frame
        .equipment
        .iter()
        .find(|row| row.slot == 3)
        .map_or(-1, |row| row.def.id);
    spell
        .runes
        .iter()
        .find(|rune| !staff_provides_selected(selected, rhand, rune.id, frame.world.members))
        .map(|rune| (arbiter::count(frame, rune.id), rune.count.max(1)))
}

/// One consumed rune is enough to acknowledge a cast, including a splash.
pub(crate) fn rune_count(
    spell: &SpellFact,
    frame: &Frame<'_>,
    tables: &CombatTables,
) -> Option<(i32, i32)> {
    let rhand = frame
        .equipment
        .iter()
        .find(|row| row.slot == 3)
        .map_or(-1, |row| row.def.id);
    spell
        .runes
        .iter()
        .find(|rune| !staff_provides(tables, rhand, rune.id, frame.world.members))
        .map(|rune| (arbiter::count(frame, rune.id), rune.count.max(1)))
}

pub(crate) fn strongest(
    frame: &Frame<'_>,
    tables: &CombatTables,
    target: Option<ActorRef>,
    mode: CastMode,
    rejected: u32,
) -> Option<u8> {
    tables
        .selected()
        .spells()
        .iter()
        .enumerate()
        .filter(|(index, spell)| {
            *index < 32
                && rejected & (1 << index) == 0
                && (mode == CastMode::Manual || spell.autocast_selectable)
                && castable(spell, frame, tables, target)
        })
        .max_by_key(|(_, spell)| (spell.maxhit, spell.level))
        .map(|(index, _)| index as u8)
}

fn staff_provides_selected(
    selected: &SelectedGameData,
    rhand: i32,
    rune: i32,
    members: bool,
) -> bool {
    stands_in(
        selected,
        rhand,
        rune,
        if members { Truth::True } else { Truth::False },
    )
}
