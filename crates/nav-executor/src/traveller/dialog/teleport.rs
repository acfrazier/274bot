use super::*;

/// The magic side-tab index (the 2004 icon order: combat 0, stats 1,
/// quests 2, inventory 3, equipment 4, prayer 5, magic 6).
pub(super) const MAGIC_TAB: usize = 6;

/// One standard spellbook teleport: the packed landing tile the edge's
/// `to` identifies, the spellbook button's label word (`Cast @gre@<word>
/// teleport`, the 2004 spellbook text), and the 2004 spellbook component
/// id used when the live tree carries no matching button text.
#[derive(Debug, Clone, Copy)]
pub(super) struct SpellTeleport {
    dest: &'static str,
    to: WorldTile,
    fallback_com_id: i32,
}

/// The seven spell teleports `derive_transports` packs (from
/// `magic_spells.dbrow` `tele_coord` + runes). A spell edge carries no
/// widget on the wire (`loc_id` 0), so the traveller resolves the button
/// from the landing.
pub(super) const SPELL_TELEPORTS: &[SpellTeleport] = &[
    SpellTeleport {
        dest: "Varrock",
        to: WorldTile {
            x: 3213,
            z: 3424,
            level: 0,
        },
        fallback_com_id: 1164,
    },
    SpellTeleport {
        dest: "Lumbridge",
        to: WorldTile {
            x: 3221,
            z: 3218,
            level: 0,
        },
        fallback_com_id: 1167,
    },
    SpellTeleport {
        dest: "Falador",
        to: WorldTile {
            x: 2965,
            z: 3378,
            level: 0,
        },
        fallback_com_id: 1170,
    },
    SpellTeleport {
        dest: "Camelot",
        to: WorldTile {
            x: 2757,
            z: 3478,
            level: 0,
        },
        fallback_com_id: 1174,
    },
    SpellTeleport {
        dest: "Ardougne",
        to: WorldTile {
            x: 2661,
            z: 3301,
            level: 0,
        },
        fallback_com_id: 1540,
    },
    SpellTeleport {
        dest: "Watchtower",
        to: WorldTile {
            x: 2933,
            z: 4713,
            level: 2,
        },
        fallback_com_id: 1541,
    },
    SpellTeleport {
        dest: "Trollheim",
        to: WorldTile {
            x: 2890,
            z: 3679,
            level: 0,
        },
        fallback_com_id: 7455,
    },
];

/// The outcome of sending a packed teleport hop's op.
pub(in crate::traveller) enum TeleportSend {
    /// The op was accepted; the hop now settles `arrived(to)`.
    Sent,
    /// The interact/press was refused by the driver.
    Refused(SendReason),
    /// A carried item has no bound inventory view yet, or the driver
    /// dropped the spell-button press. The wait names the actual missing
    /// control, never a scene loc that teleports do not use.
    Wait(TeleportWait),
    /// A packed prerequisite is unmet or a spell landing is unsupported.
    Blocked(BlockedWhy),
}

pub(in crate::traveller) enum TeleportWait {
    InventoryItem(i32),
    SpellButton(i32),
}

impl From<TeleportWait> for BlockedWhy {
    fn from(wait: TeleportWait) -> Self {
        match wait {
            TeleportWait::InventoryItem(item_id) => {
                Self::TeleportInventoryControlUnavailable { item_id }
            }
            TeleportWait::SpellButton(button_id) => Self::TeleportSpellButtonRejected { button_id },
        }
    }
}

/// The magic-tab button of a spell teleport edge: the standard spell the
/// edge's landing names, looked up live by the spellbook button text
/// (`Cast @gre@<dest> teleport`, the 2004 label), else the 2004
/// spellbook component id. `None` when the landing is not one of the
/// seven standard spellbook teleports (a pack row this model cannot
/// execute).
pub(super) fn spell_button(snapshot: &GameSnapshot, edge: &TransportEdge) -> Option<i32> {
    let spell = SPELL_TELEPORTS.iter().find(|s| s.to == edge.to)?;
    let root = snapshot
        .side_tabs()
        .get(MAGIC_TAB)
        .map(|t| t.root_component_id)
        .unwrap_or(-1);
    let label = format!("Cast @gre@{} teleport", spell.dest);
    if root != -1 {
        let com_id = api::query::widget_search::button_by_text(snapshot, root, &label);
        if com_id != -1 {
            return Some(com_id);
        }
    }
    Some(spell.fallback_com_id)
}

/// The widget view for `com_id` in the snapshot's open roots or side
/// tabs, `None` when no live tree carries it.
pub(super) fn find_component(snapshot: &GameSnapshot, com_id: i32) -> Option<&WidgetView> {
    snapshot
        .widgets()
        .iter()
        .chain(snapshot.side_tabs().iter().flat_map(|t| t.widgets.iter()))
        .find(|w| w.component_id == com_id)
}

/// The Magic skill's stat index (the 2004 skill order).
const MAGIC_SKILL: i32 = 6;

/// The navigation snapshot as the shared spell-requirement core's
/// observation ([`api::spell_requirements`]). It carries no world-type fact;
/// the planner already refused members edges on a free world.
struct SnapshotObserver<'a>(&'a GameSnapshot);

impl api::spell_requirements::SpellObserver for SnapshotObserver<'_> {
    fn magic_level(&self) -> Option<i32> {
        self.0
            .stats()
            .iter()
            .find(|stat| stat.index == MAGIC_SKILL)
            .map(|stat| stat.effective)
    }

    fn members_world(&self) -> api::selected::Truth {
        api::selected::Truth::Unknown
    }

    fn pack_count(&self, id: i32) -> Option<i32> {
        Some(self.0.inv_count(id))
    }

    fn right_hand(&self) -> Option<Option<i32>> {
        Some(
            self.0
                .equipment()
                .iter()
                .find(|row| row.slot == api::spell_requirements::RIGHT_HAND_SLOT)
                .map(|row| row.def.id),
        )
    }

    fn worn(&self, id: i32) -> Option<bool> {
        Some(self.0.equipment().iter().any(|row| row.def.id == id))
    }
}

fn rune_row(&(id, count): &(i32, i32)) -> api::game_data::SpellRune {
    api::game_data::SpellRune {
        alias: String::new(),
        id,
        name: String::new(),
        count,
    }
}

/// What a spell-teleport edge's packed requirements (the Magic level and the
/// runes) say, decided by the shared core so a wielded staff stands in for its
/// rune here as it does for every other caster. The snapshot carries no world
/// type, so the shared fallback counts no members staff. `None`: nothing
/// blocks the press. A spell costs at most three runes (`runesrequired`,
/// `magic.rs2:36-47`); the packed rows stay stack-inline.
fn spell_requirement_blocked(
    snapshot: &GameSnapshot,
    edge: &TransportEdge,
    staves: &dyn api::spell_requirements::StaffSupply,
) -> Option<BlockedWhy> {
    let level = edge
        .skill_req
        .iter()
        .find(|(skill, _)| *skill == MAGIC_SKILL)
        .map_or(0, |&(_, level)| level);
    const INLINE: usize = 4;
    let packed = edge.item_req.iter().chain(&edge.consumed_req);
    let total = packed.clone().count();
    let inline: [api::game_data::SpellRune; INLINE] =
        std::array::from_fn(|index| rune_row(packed.clone().nth(index).unwrap_or(&(-1, 0))));
    let spilled: Vec<api::game_data::SpellRune>;
    let runes: &[api::game_data::SpellRune] = if total <= INLINE {
        &inline[..total]
    } else {
        spilled = packed.map(rune_row).collect();
        &spilled
    };
    let need = api::spell_requirements::SpellNeed {
        level,
        members: false,
        runes,
        worn: None,
    };
    let observer = SnapshotObserver(snapshot);
    let verdict = api::spell_requirements::check_counting_free_staves(&need, staves, &observer);
    match verdict {
        api::spell_requirements::SpellCheck::Unmet(
            api::spell_requirements::SpellUnmet::Level { needs, has },
        ) => Some(BlockedWhy::TeleportSkillRequirementUnmet {
            skill: MAGIC_SKILL,
            level: needs,
            observed: Some(has),
        }),
        api::spell_requirements::SpellCheck::Unobserved(
            api::spell_requirements::Unobserved::Stats,
        ) => Some(BlockedWhy::TeleportSkillRequirementUnmet {
            skill: MAGIC_SKILL,
            level,
            observed: None,
        }),
        api::spell_requirements::SpellCheck::Unmet(
            api::spell_requirements::SpellUnmet::Runes { rune, held },
        ) => Some(BlockedWhy::TeleportItemRequirementUnmet {
            count: rune.count,
            item_id: rune.id,
            carried: held,
        }),
        _ => None,
    }
}

fn teleport_requirements_blocked(
    snapshot: &GameSnapshot,
    edge: &TransportEdge,
    spell: bool,
) -> Option<BlockedWhy> {
    for &(skill, level) in &edge.skill_req {
        if spell && skill == MAGIC_SKILL {
            continue;
        }
        let effective = snapshot
            .stats()
            .iter()
            .find(|stat| stat.index == skill)
            .map(|stat| stat.effective);
        if effective.is_none_or(|effective| effective < level) {
            return Some(BlockedWhy::TeleportSkillRequirementUnmet {
                skill,
                level,
                observed: effective,
            });
        }
    }
    if spell {
        return None;
    }
    for &(id, count) in edge.item_req.iter().chain(&edge.consumed_req) {
        let carried = snapshot.inv_count(id);
        if carried < count {
            return Some(BlockedWhy::TeleportItemRequirementUnmet {
                count,
                item_id: id,
                carried,
            });
        }
    }
    None
}

fn teleport_jewellery_send<D: Driver>(
    snapshot: &GameSnapshot,
    d: &mut D,
    edge: &TransportEdge,
) -> TeleportSend {
    let Some(item) = snapshot
        .inventory()
        .iter()
        .find(|it| it.def.id == edge.loc_id)
    else {
        return TeleportSend::Wait(TeleportWait::InventoryItem(edge.loc_id));
    };
    let mut ix = Interactions::new(snapshot, d);
    match ix.interact(OpTarget::Item(item), ActionSpec::Operation(edge.option)) {
        SendResult::Sent { .. } => TeleportSend::Sent,
        SendResult::Refused { reason, .. } => TeleportSend::Refused(reason),
    }
}

fn teleport_spell_send<D: Driver>(
    snapshot: &GameSnapshot,
    d: &mut D,
    edge: &TransportEdge,
) -> TeleportSend {
    let Some(com_id) = spell_button(snapshot, edge) else {
        return TeleportSend::Blocked(BlockedWhy::UnsupportedSpellTeleport { to: edge.to });
    };
    let Some(widget) = find_component(snapshot, com_id) else {
        return if press(d, com_id) {
            TeleportSend::Sent
        } else {
            TeleportSend::Wait(TeleportWait::SpellButton(com_id))
        };
    };
    let mut ix = Interactions::new(snapshot, d);
    match ix.press(widget) {
        SendResult::Sent { .. } => TeleportSend::Sent,
        SendResult::Refused { reason, .. } => TeleportSend::Refused(reason),
    }
}

/// Send a packed `TransportKind::Teleport` hop's op: a held-item Rub
/// (`OP_HELD<option>` on the charged jewellery obj the edge names) or the
/// spellbook button of the standard spell the edge's landing names (a
/// gated IF_BUTTON press on the live button, else the unconditional 2004
/// fallback id). Never the WalkTo `::tele` cheat.
///
/// A spell edge's requirements are the shared spell core's; a jewellery edge
/// keeps the general skill and item loops (the charged item is the
/// requirement).
pub(in crate::traveller) fn teleport_send<D: Driver>(
    snapshot: &GameSnapshot,
    d: &mut D,
    edge: &TransportEdge,
    staves: Option<&dyn api::spell_requirements::StaffSupply>,
) -> TeleportSend {
    let spell = edge.loc_id <= 0;
    if spell {
        if let Some(why) = spell_requirement_blocked(snapshot, edge, staves.unwrap_or(&())) {
            return TeleportSend::Blocked(why);
        }
    }
    if let Some(why) = teleport_requirements_blocked(snapshot, edge, spell) {
        return TeleportSend::Blocked(why);
    }
    if edge.loc_id > 0 {
        teleport_jewellery_send(snapshot, d, edge)
    } else {
        teleport_spell_send(snapshot, d, edge)
    }
}
