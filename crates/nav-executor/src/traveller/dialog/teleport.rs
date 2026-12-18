use super::*;

#[cfg(test)]
mod tests;

/// The magic side-tab index (the 2004 icon order: combat 0, stats 1,
/// quests 2, inventory 3, equipment 4, prayer 5, magic 6).
pub(super) const MAGIC_TAB: usize = 6;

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

fn spell_button(
    snapshot: &GameSnapshot,
    to: WorldTile,
    revision: api::ClientRevision,
) -> Option<i32> {
    let data = api::game_data::for_revision(revision).ok()?;
    let spell = data
        .teleports()
        .iter()
        .find(|spell| WorldTile::new(spell.x, spell.z, spell.plane) == to && spell.available())?;
    if let Some(tab) = snapshot
        .side_tabs()
        .get(MAGIC_TAB)
        .filter(|tab| tab.root_component_id != -1)
    {
        let label = format!("Cast @gre@{} teleport", spell.name);
        let id = api::query::widget_search::button_by_text(snapshot, tab.root_component_id, &label);
        if id != -1 {
            return Some(id);
        }
    }
    Some(spell.component_id)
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

const MAGIC_SKILL: i32 = api::Skill::Magic.stat_id();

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
    let Some(com_id) = spell_button(snapshot, edge.to, d.revision()) else {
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
/// gated IF_BUTTON press on the live button, else the selected revision's component).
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
