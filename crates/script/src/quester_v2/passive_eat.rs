//! Passive low-HP food eating for Quester v2 outside combat steps.
//!
//! Protects low-HP accounts against non-combat chip damage (e.g. Dwarf Cannon
//! railing cuts, Underground Pass traps, or aggressive mobs while walking)
//! without ever consuming items listed in `doc.must_keep` or `doc.items`.

use super::emit::PendingEmit;
use super::exec::StepExec;
use super::exec_lookup::chat_is_open;
use super::schema::{resolve_item_id, QuestDoc, QuestStep};
use crate::interact::InteractReq;
use crate::native::NativeTick;
use crate::prep::food::food_hp_per_slot;
use api::game_data::SelectedGameData;
use api::snapshot::SnapshotView;

#[derive(Clone, Copy)]
pub(super) enum PassiveEatMode {
    Suppress,
    EmergencyOnly,
    Normal,
}

impl PassiveEatMode {
    pub(super) fn for_step(step: &QuestStep, active: Option<&StepExec>) -> Self {
        if matches!(step, QuestStep::Wait { no_eat: true, .. })
            || active.is_some_and(StepExec::suppress_eat)
        {
            Self::Suppress
        } else if active.is_some_and(StepExec::is_in_dialogue) {
            Self::EmergencyOnly
        } else {
            Self::Normal
        }
    }
}

#[derive(Default)]
pub(super) struct PassiveEat {
    emit: PendingEmit,
    last_eat_tick: Option<u64>,
    protected_doc_id: Option<String>,
    protected_ids: Vec<i32>,
}

impl PassiveEat {
    pub(super) fn new() -> Self {
        Self::default()
    }

    fn protected_ids(&mut self, selected: &SelectedGameData, doc: &QuestDoc) -> &[i32] {
        if self.protected_doc_id.as_deref() != Some(doc.id.as_str()) {
            match &mut self.protected_doc_id {
                Some(cached) => cached.clone_from(&doc.id),
                None => self.protected_doc_id = Some(doc.id.clone()),
            }
            self.protected_ids.clear();
            self.protected_ids.extend(
                doc.must_keep
                    .iter()
                    .filter_map(|name| resolve_item_id(selected, name)),
            );
            self.protected_ids.extend(
                doc.items
                    .iter()
                    .filter_map(|req| resolve_item_id(selected, &req.item)),
            );
            self.protected_ids.sort_unstable();
            self.protected_ids.dedup();
        }
        &self.protected_ids
    }

    pub(super) fn poll(
        &mut self,
        selected: &SelectedGameData,
        doc: &QuestDoc,
        mode: PassiveEatMode,
        tick: &mut NativeTick<'_>,
    ) -> bool {
        if self.emit.busy() {
            self.emit.poll(tick.actions, &mut tick.cx);
            return true;
        }
        let now = tick.cx.evidence().tick;
        let cooled = self
            .last_eat_tick
            .is_none_or(|t| now.saturating_sub(t) >= 3);
        if matches!(mode, PassiveEatMode::Suppress) || !cooled {
            return false;
        }
        let emergency_only = matches!(mode, PassiveEatMode::EmergencyOnly);
        let modal_open = {
            let snap = tick.cx.snapshot();
            chat_is_open(&snap) || snap.main_modal().is_some_and(|m| m.value.root >= 0)
        };
        if modal_open {
            return false;
        }
        let protected = self.protected_ids(selected, doc);
        let req = {
            let snap = tick.cx.snapshot();
            find_passive_food_req(selected, protected, &snap, emergency_only)
        };
        let sent = req.is_some_and(|r| self.emit.send(tick.actions, &mut tick.cx, r));
        if sent {
            self.last_eat_tick = Some(now);
        }
        sent
    }
}

fn find_passive_food_req(
    selected: &SelectedGameData,
    protected_ids: &[i32],
    snap: &SnapshotView<'_>,
    emergency_only: bool,
) -> Option<InteractReq> {
    let hp = snap.stats()?.value.iter().find(|s| s.index == 3)?;
    let healthy = if emergency_only {
        hp.effective * 4 > hp.base && hp.effective > 6
    } else {
        hp.effective * 3 > hp.base * 2 && hp.effective > 6
    };
    if hp.effective <= 0 || hp.base <= 0 || healthy {
        return None;
    }
    let inv = snap.inventory()?.value;
    let best = inv
        .iter()
        .filter(|r| r.count > 0 && protected_ids.binary_search(&r.def.id).is_err())
        .filter_map(|r| Some((food_hp_per_slot(selected, r.def.id, true)?, r)))
        .max_by_key(|(heal, _)| *heal)?
        .1;
    Some(InteractReq::Held {
        name: best.def.name.clone().unwrap_or_default(),
        action: "Eat".to_owned(),
        target_item_id: Some(best.def.id),
        slot: Some(best.slot),
    })
}
