//! Seat-kind and native-kind wire mappings shared by the batch
//! encoders and the seat decoder.

use super::*;

pub(super) fn seat_kind_wire(kind: NativeKind) -> Result<SeatKind, String> {
    match kind {
        NativeKind::Gather | NativeKind::Combat | NativeKind::Acquire => {
            Err("native gather/combat/acquire starts are Luau-only".into())
        }
        _ => seat_kind_mapped(kind)
            .ok_or_else(|| format!("native start kind {kind:?} has no seat wire mapping")),
    }
}

fn seat_kind_activity_group(kind: NativeKind) -> Option<SeatKind> {
    match kind {
        NativeKind::Hunt => Some(SeatKind::Hunt),
        NativeKind::Quester => Some(SeatKind::Quester),
        NativeKind::DeathRecovery => Some(SeatKind::DeathRecovery),
        NativeKind::QuestProgress => Some(SeatKind::QuestProgress),
        NativeKind::Walk => Some(SeatKind::Walk),
        NativeKind::Dialogue => Some(SeatKind::Dialogue),
        _ => None,
    }
}

fn seat_kind_bank_group(kind: NativeKind) -> Option<SeatKind> {
    match kind {
        NativeKind::BankPlan => Some(SeatKind::BankPlan),
        NativeKind::BankNearest => Some(SeatKind::BankNearest),
        NativeKind::PeriodicBank => Some(SeatKind::PeriodicBank),
        NativeKind::Shop => Some(SeatKind::Shop),
        NativeKind::Trade => Some(SeatKind::Trade),
        NativeKind::PartnerTrade => Some(SeatKind::PartnerTrade),
        _ => None,
    }
}

fn seat_kind_social_group(kind: NativeKind) -> Option<SeatKind> {
    match kind {
        NativeKind::MakeX => Some(SeatKind::MakeX),
        NativeKind::Teleport => Some(SeatKind::Teleport),
        NativeKind::Reach => Some(SeatKind::Reach),
        NativeKind::Prayer => Some(SeatKind::Prayer),
        NativeKind::Autocast => Some(SeatKind::Autocast),
        _ => None,
    }
}

fn seat_kind_combat_group(kind: NativeKind) -> Option<SeatKind> {
    match kind {
        NativeKind::Special => Some(SeatKind::Special),
        NativeKind::Modals => Some(SeatKind::Modals),
        NativeKind::Fire => Some(SeatKind::Fire),
        NativeKind::Clue => Some(SeatKind::Clue),
        NativeKind::Duel => Some(SeatKind::Duel),
        NativeKind::CakeStall => Some(SeatKind::CakeStall),
        NativeKind::CastNpc => Some(SeatKind::CastNpc),
        _ => None,
    }
}

fn seat_kind_mapped(kind: NativeKind) -> Option<SeatKind> {
    seat_kind_activity_group(kind)
        .or_else(|| seat_kind_bank_group(kind))
        .or_else(|| seat_kind_social_group(kind))
        .or_else(|| seat_kind_combat_group(kind))
}

pub(super) fn native_kind_from_wire(kind: SeatKind) -> Result<NativeKind, String> {
    match kind {
        SeatKind::Gather | SeatKind::Combat => {
            Err("native gather/combat starts are Luau-only".into())
        }
        SeatKind::None => Err("native start has no family kind".into()),
        _ => native_kind_mapped(kind)
            .ok_or_else(|| format!("native start has unknown family kind {kind:?}")),
    }
}

fn native_kind_adventure_group(kind: SeatKind) -> Option<NativeKind> {
    match kind {
        SeatKind::Hunt => Some(NativeKind::Hunt),
        SeatKind::Quester => Some(NativeKind::Quester),
        SeatKind::DeathRecovery => Some(NativeKind::DeathRecovery),
        SeatKind::QuestProgress => Some(NativeKind::QuestProgress),
        SeatKind::Walk => Some(NativeKind::Walk),
        SeatKind::Dialogue => Some(NativeKind::Dialogue),
        _ => None,
    }
}

fn native_kind_bank_group(kind: SeatKind) -> Option<NativeKind> {
    match kind {
        SeatKind::BankPlan => Some(NativeKind::BankPlan),
        SeatKind::BankNearest => Some(NativeKind::BankNearest),
        SeatKind::PeriodicBank => Some(NativeKind::PeriodicBank),
        SeatKind::Shop => Some(NativeKind::Shop),
        SeatKind::Trade => Some(NativeKind::Trade),
        SeatKind::PartnerTrade => Some(NativeKind::PartnerTrade),
        _ => None,
    }
}

fn native_kind_social_group(kind: SeatKind) -> Option<NativeKind> {
    match kind {
        SeatKind::MakeX => Some(NativeKind::MakeX),
        SeatKind::Teleport => Some(NativeKind::Teleport),
        SeatKind::Reach => Some(NativeKind::Reach),
        SeatKind::Prayer => Some(NativeKind::Prayer),
        SeatKind::Autocast => Some(NativeKind::Autocast),
        _ => None,
    }
}

fn native_kind_combat_group(kind: SeatKind) -> Option<NativeKind> {
    match kind {
        SeatKind::Special => Some(NativeKind::Special),
        SeatKind::Modals => Some(NativeKind::Modals),
        SeatKind::Fire => Some(NativeKind::Fire),
        SeatKind::Clue => Some(NativeKind::Clue),
        SeatKind::Duel => Some(NativeKind::Duel),
        SeatKind::CakeStall => Some(NativeKind::CakeStall),
        SeatKind::CastNpc => Some(NativeKind::CastNpc),
        _ => None,
    }
}

fn native_kind_mapped(kind: SeatKind) -> Option<NativeKind> {
    native_kind_adventure_group(kind)
        .or_else(|| native_kind_bank_group(kind))
        .or_else(|| native_kind_social_group(kind))
        .or_else(|| native_kind_combat_group(kind))
}
