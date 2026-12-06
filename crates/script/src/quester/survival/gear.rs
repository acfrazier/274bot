//! Worn-kit defence and the gear a stage needs from the bank.
use super::CompiledSurvival;
use crate::combat::risk::UnknownWhy;
use crate::combat::CompiledKit;
use crate::native_bank::BankItem;
use crate::quester::compile::CompiledProvisioning;
use api::stock::Stock;
use std::sync::Arc;

impl CompiledSurvival {
    pub(super) fn defence(&self, kit: &CompiledKit) -> Result<[i16; 4], UnknownWhy> {
        self.defence_ids(kit.worn.iter().map(|&(_, id)| id))
    }

    pub(super) fn defence_ids(
        &self,
        ids: impl Iterator<Item = i32>,
    ) -> Result<[i16; 4], UnknownWhy> {
        let mut defence = [0i16; 4];
        for id in ids {
            let bonus = self
                .tables
                .selected()
                .item_combat_bonus(id)
                .ok_or(UnknownWhy::MissingFacts)?;
            for (sum, value) in defence.iter_mut().zip([
                bonus.stabdefence,
                bonus.slashdefence,
                bonus.crushdefence,
                bonus.rangedefence,
            ]) {
                *sum = sum.checked_add(value).ok_or(UnknownWhy::Overflow)?;
            }
        }
        Ok(defence)
    }

    pub(super) fn wear_mask(&self, id: i32) -> Option<u16> {
        let item = self.tables.selected().item_by_id(id)?;
        let mut mask = 0u16;
        for slot in [
            item.wear_position,
            item.wear_position_2,
            item.wear_position_3,
        ] {
            if slot >= 0 {
                mask |= 1u16.checked_shl(u32::try_from(slot).ok()?)?;
            }
        }
        (mask != 0).then_some(mask)
    }

    pub(super) fn gear_allowed(
        &self,
        id: i32,
        stock: Stock<'_>,
        owner: Option<&CompiledProvisioning>,
    ) -> bool {
        owner.is_none_or(|owner| {
            crate::quester::compile::inventory::gear_allowed(
                self.tables.selected(),
                id,
                stock,
                &owner.managed_items,
                &owner.carried_items,
                self.equipment_slots,
            )
        })
    }

    pub(super) fn owned_defence(
        &self,
        kit: &CompiledKit,
        stock: Stock<'_>,
        owner: &CompiledProvisioning,
    ) -> Result<[i16; 4], UnknownWhy> {
        let selected = self.tables.selected();
        let mut worn = [-1; u16::BITS as usize];
        for row in stock.worn.ok_or(UnknownWhy::MissingFacts)? {
            if row.count <= 0 {
                continue;
            }
            let slot = selected
                .item_by_id(row.def.id)
                .and_then(|item| usize::try_from(item.wear_position).ok())
                .filter(|&slot| slot < worn.len())
                .ok_or(UnknownWhy::MissingFacts)?;
            worn[slot] = row.def.id;
        }
        for &(_, id) in kit.worn.iter() {
            if !self.gear_allowed(id, stock, Some(owner)) {
                continue;
            }
            let mask = self.wear_mask(id).ok_or(UnknownWhy::MissingFacts)?;
            for existing in &mut worn {
                if *existing >= 0
                    && self
                        .wear_mask(*existing)
                        .is_none_or(|existing| existing & mask != 0)
                {
                    *existing = -1;
                }
            }
            let slot = selected
                .item_by_id(id)
                .and_then(|item| usize::try_from(item.wear_position).ok())
                .filter(|&slot| slot < worn.len())
                .ok_or(UnknownWhy::MissingFacts)?;
            worn[slot] = id;
        }
        self.defence_ids(worn.into_iter().filter(|&id| id >= 0))
    }

    pub(super) fn add_gear(
        &self,
        kit: &CompiledKit,
        gear: &mut Vec<BankItem>,
        stock: Stock<'_>,
        owner: Option<&CompiledProvisioning>,
    ) -> Result<(), UnknownWhy> {
        for &(_, id) in kit.worn.iter() {
            if !self.gear_allowed(id, stock, owner) {
                continue;
            }
            if let Some(index) = gear.iter().position(|known| known.id == id) {
                let item = gear.remove(index);
                gear.push(item);
                continue;
            }
            let name = self
                .tables
                .selected()
                .item_by_id(id)
                .and_then(|item| item.name.as_deref())
                .ok_or(UnknownWhy::MissingFacts)?;
            gear.push(BankItem {
                id,
                name: Arc::from(name),
            });
        }
        Ok(())
    }
}
