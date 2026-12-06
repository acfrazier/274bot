use super::*;

pub(super) fn input_effect<'a>(
    tables: &'a CombatTables,
    active: Style,
    row: PlanRow,
) -> crate::combat::schedule::InputEffect<'a> {
    match row.kind {
        RowKind::Eat => crate::combat::schedule::InputEffect::Food(
            tables.food(row.id).expect("planned food fact"),
        ),
        RowKind::CureFruit => crate::combat::schedule::InputEffect::CureFruit,
        RowKind::Attack if active == Style::Ranged => {
            crate::combat::schedule::InputEffect::RangedAttack
        }
        RowKind::Prayer if row.aux != 0 => crate::combat::schedule::InputEffect::PrayerOn,
        RowKind::Wear
            if tables
                .selected()
                .item_by_alias("elemental_shield")
                .is_some_and(|item| item.id == row.id) =>
        {
            crate::combat::schedule::InputEffect::ElementalShield
        }
        _ => crate::combat::schedule::InputEffect::Standard,
    }
}

pub(super) fn weapon_prep_item(style: Style) -> PrepItem {
    match style {
        Style::Mage => PrepItem::Staff,
        Style::Melee | Style::Ranged => PrepItem::Weapon,
    }
}
pub(super) fn op_kind(kind: RowKind) -> OpKind {
    match kind {
        RowKind::Eat => OpKind::Eat,
        RowKind::Drink | RowKind::CureFruit => OpKind::Drink,
        RowKind::Prayer => OpKind::Prayer,
        RowKind::Wear => OpKind::Wear,
        RowKind::Retaliate => OpKind::Retaliate,
        RowKind::Attack => OpKind::Attack,
        RowKind::Pickup => OpKind::Pickup,
        RowKind::Cast => OpKind::Cast,
        // Autocast buttons share Style's IfButton cadence; the zero-wire
        // SideTab row is skipped in projected_schedule and settled separately.
        RowKind::Style | RowKind::Arm => OpKind::Style,
        RowKind::Empty => unreachable!("empty pending operation"),
    }
}
pub(super) fn potion_kind(code: u8) -> PotionKind {
    match code {
        0 => PotionKind::Prayer,
        1 => PotionKind::SuperAttack,
        2 => PotionKind::SuperStrength,
        3 => PotionKind::SuperDefence,
        4 => PotionKind::Ranging,
        5 => PotionKind::Magic,
        6 => PotionKind::Antifire,
        7 => PotionKind::Antipoison,
        8 => PotionKind::SuperAntipoison,
        _ => unreachable!("planned potion kind"),
    }
}

pub(super) fn unavailable(reason: &'static str) -> ActionError {
    ActionError::Unavailable(reason.into())
}
pub(super) fn prayer_bit(varp: i32) -> u16 {
    1 << (varp - api::prayer::PRAYER_VARP0)
}
pub(super) fn retaliate_on(frame: &Frame<'_>) -> bool {
    frame
        .varps
        .iter()
        .any(|row| row.index == super::super::OPTION_NODEF && row.value == 0)
}
pub(super) fn prayer_observation(frame: &Frame<'_>) -> PrayerObservation {
    let mut obs = PrayerObservation::empty();
    (obs.points, obs.max) = arbiter::stat(frame, 5);
    for row in frame.varps {
        obs.set_varp(row.index, row.value);
    }
    obs
}
pub(super) fn item_name(items: &[ItemView], id: i32) -> Result<&str, ActionError> {
    items
        .iter()
        .find(|row| row.def.id == id)
        .and_then(|row| row.def.name.as_deref())
        .ok_or_else(|| unavailable("item name"))
}
pub(super) fn held(items: &[ItemView], id: i32, action: &str) -> Result<InteractReq, ActionError> {
    let row = items
        .iter()
        .find(|row| row.def.id == id && row.count > 0)
        .ok_or_else(|| unavailable("held item"))?;
    Ok(InteractReq::Held {
        name: item_name(items, id)?.to_owned(),
        action: action.to_owned(),
        slot: Some(row.slot),
        target_item_id: None,
    })
}
pub(super) fn distance(a: api::WorldTile, b: api::WorldTile) -> i32 {
    if a.level != b.level {
        i32::MAX
    } else {
        (a.x - b.x).abs().max((a.z - b.z).abs())
    }
}
pub(super) fn pack_tile(tile: api::WorldTile) -> i32 {
    (tile.x & 0x3fff) | ((tile.z & 0x3fff) << 14) | ((tile.level & 3) << 28)
}
pub(super) fn unpack_tile(packed: i32) -> api::WorldTile {
    api::WorldTile {
        x: packed & 0x3fff,
        z: (packed >> 14) & 0x3fff,
        level: (packed >> 28) & 3,
    }
}

pub(super) fn actor_token(actor: ActorRef) -> i32 {
    i32::from(actor.index)
        | if actor.kind == ActorKind::Player {
            1 << 16
        } else {
            0
        }
}
