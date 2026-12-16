//! The family dispatch table and live-row queries.

use serde_json::Value;

use super::bank_family::{bank_family_descriptor, SHOP_BUY_BY_ID_FAMILY};
use super::begin::begin_row;
use super::cx::Hook;
use super::family::{Family, Handle, Started};
use super::host::{flush_deferred_bank_cancels, Host, HOST};

/// One registered family.
pub(super) struct Entry {
    pub(super) name: &'static str,
    pub(super) callbacks: &'static [&'static str],
    pub(super) kick_on_start: bool,
    pub(super) begin: fn(Handle, Value, Vec<Hook>, usize) -> Started,
}

pub(super) const fn entry<F: Family>() -> Entry {
    Entry {
        name: F::NAME,
        callbacks: F::CALLBACKS,
        kick_on_start: F::KICK_ON_START,
        begin: begin_row::<F>,
    }
}

/// Every registered family, by name. The only machine dispatch table.
pub(super) const FAMILIES: &[Entry] = &[
    entry::<crate::compat::teleport::Teleport>(),
    entry::<crate::compat::prayer::Prayer>(),
    entry::<crate::compat::autocast::Autocast>(),
    entry::<crate::compat::arm_autocast::ArmAutocastTask>(),
    entry::<crate::compat::bank_magic::BankMagic>(),
    entry::<crate::compat::special::Special>(),
    entry::<crate::compat::modals::Modals>(),
    entry::<crate::compat::economy::fire::LightFire>(),
    entry::<crate::compat::economy::fire::WaitForFireSpace>(),
    entry::<crate::compat::eating::EatSelectedFoodRow>(),
    entry::<crate::compat::fight_upkeep::BuryInFight>(),
    entry::<crate::compat::economy::shop::Shop>(),
    entry::<crate::compat::cake_stall::CakeStall>(),
    entry::<crate::compat::economy::production::ChatDialog>(),
    entry::<crate::compat::ride_spinning_wheel::RideSpinningWheel>(),
    entry::<crate::compat::flax_pocket::CarveFlaxPocket>(),
    entry::<crate::compat::reach::NpcDialog>(),
    entry::<crate::compat::reach::SceneTarget>(),
    entry::<crate::compat::economy::dialog::Dialog>(),
    entry::<crate::compat::economy::trade::Trade>(),
    entry::<crate::compat::economy::trade::PartnerTrade>(),
    entry::<crate::compat::hunt::Hunt<script::hunt::fight::FightKind>>(),
    entry::<crate::compat::hunt::Hunt<script::hunt::fight::HoldKind>>(),
    entry::<crate::compat::hunt::Hunt<script::hunt::fight::RetreatKind>>(),
    entry::<crate::compat::hunt::Hunt<script::hunt::fight::WalkSpotKind>>(),
    entry::<crate::compat::hunt::Hunt<script::hunt::lair::Enter>>(),
    entry::<crate::compat::hunt::Hunt<script::hunt::leave::Leave>>(),
    entry::<crate::compat::hunt::Hunt<script::hunt::key::Key>>(),
    entry::<crate::compat::hunt::Hunt<script::hunt::cell::Cell>>(),
    entry::<crate::compat::hunt::Hunt<script::hunt::bank::Bank>>(),
    entry::<crate::compat::hunt::WaitFed>(),
    entry::<crate::compat::hunt::TeleportOut>(),
    entry::<crate::compat::hunt::Acquire>(),
    entry::<crate::compat::clue::Clue>(),
    entry::<crate::compat::economy::duel::DuelHandshake>(),
    entry::<crate::compat::economy::duel::DuelHelper>(),
    entry::<crate::compat::economy::duel::DuelTravel>(),
    entry::<crate::compat::economy::duel::DuelClose>(),
    entry::<crate::compat::quest_progress::ProgressQuery>(),
    entry::<crate::compat::quest_progress::CastNpc>(),
    entry::<crate::compat::quest_journal::QuestJournal>(),
    entry::<crate::compat::reach_entity::EntityOp>(),
    entry::<crate::compat::reach_entity::LocOp>(),
    entry::<crate::compat::climb_ladder::ClimbLadder>(),
    entry::<crate::compat::cross_teleport_door::CrossTeleportDoor>(),
    entry::<crate::compat::reach_entity::WalkHops>(),
    entry::<crate::compat::travel::WalkResilient>(),
    entry::<crate::compat::travel::ToolVendorWalk>(),
    entry::<crate::compat::travel::ProbeDest>(),
    entry::<crate::compat::travel::WalkOpening>(),
    entry::<crate::compat::travel::DirectWalk>(),
    entry::<crate::compat::travel::DirectClick>(),
    entry::<crate::compat::travel::WalkTo>(),
    entry::<crate::compat::travel::ReturnToAnchor>(),
    entry::<crate::compat::bank_withdraw::WithdrawTo>(),
    entry::<crate::compat::bank_withdraw::CloseConfirm>(),
    entry::<crate::compat::bank_teleport::Stock>(),
    entry::<crate::compat::bank_teleport::Cast>(),
    entry::<crate::compat::bank_teleport::Depart>(),
    entry::<crate::compat::bank_teleport::Hop>(),
    entry::<crate::compat::nearest_bank::OpenNearestBank>(),
    entry::<crate::compat::periodic_bank::PeriodicBank>(),
    entry::<crate::compat::death_recovery::DeathRecovery>(),
    #[cfg(test)]
    entry::<super::tests::Probe>(),
    #[cfg(test)]
    entry::<super::tests::Solo>(),
    #[cfg(test)]
    entry::<super::tests::Hooked>(),
    #[cfg(test)]
    entry::<super::tests::Burst>(),
    #[cfg(test)]
    entry::<super::tests::Present>(),
    #[cfg(test)]
    entry::<super::tests::Nested>(),
    #[cfg(test)]
    entry::<super::tests::SoloHooked>(),
    #[cfg(test)]
    entry::<super::tests::Kicked>(),
    #[cfg(test)]
    entry::<super::tests::Ask>(),
    #[cfg(test)]
    entry::<super::tests::NotificationOrder>(),
    #[cfg(test)]
    entry::<super::tests::Inline>(),
    #[cfg(test)]
    entry::<super::tests::SoloAsker>(),
    #[cfg(test)]
    entry::<super::tests::Walker>(),
];

/// The callback names `family` holds at start, or `None` if unregistered.
pub(crate) fn callbacks_of(family: &str) -> Option<&'static [&'static str]> {
    if let Some(descriptor) = bank_family_descriptor(family) {
        return Some(descriptor.callbacks);
    }
    if let Some(entry) = registered(family) {
        return Some(entry.callbacks);
    }
    (family == SHOP_BUY_BY_ID_FAMILY).then_some(&[])
}

/// The registered entry named `family`, if any.
fn registered(family: &str) -> Option<&'static Entry> {
    FAMILIES.iter().find(|entry| entry.name == family)
}

/// Whether a live row of `family` is running; a row a pass is stepping counts, and a refusing
/// start supersedes nothing.
pub(crate) fn live(family: &str) -> bool {
    HOST.with(|host| family_row_running(&host.borrow(), family))
}

fn family_row_running(host: &Host, family: &str) -> bool {
    host.rows.iter().any(|row| row.family == family)
        || host.stepping.iter().any(|row| row.family == family)
}

/// Whether a native bank transfer is pending or admitted on this isolate.
pub(crate) fn bank_transfer_busy() -> bool {
    flush_deferred_bank_cancels();
    HOST.with(|host| transfer_pending(&host.borrow()))
}

fn transfer_pending(host: &Host) -> bool {
    host.bank_mirrors
        .iter()
        .any(|mirror| mirror.transfer_busy && mirror.terminal.is_none())
}

/// Whether `start` should drive `family` once before returning Running.
pub(crate) fn kick_on_start(family: &str) -> bool {
    registered(family).is_some_and(|entry| entry.kick_on_start)
}
