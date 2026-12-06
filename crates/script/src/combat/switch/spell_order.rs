//! The explicit spell order of a request: which spell rows it names.

use super::*;

/// Whether the spell `alias` names is the spell table's row `index`.
fn spell_is(tables: &CombatTables, alias: &str, index: usize) -> bool {
    magic::spell_index(tables, alias).is_some_and(|found| usize::from(found) == index)
}

impl Combat {
    /// Whether the explicit spell order, when the request has one, lets the
    /// spell at `index` be cast.
    pub(super) fn spell_ordered(&self, index: usize) -> bool {
        match self.request.spells.as_ref() {
            None => true,
            Some(_) => self.request.fallback_spells || self.spell_named_in(index),
        }
    }

    /// Whether the request's explicit spell order names the spell at `index`.
    fn spell_named_in(&self, index: usize) -> bool {
        let Some(order) = self.request.spells.as_ref() else {
            return false;
        };
        order
            .iter()
            .any(|named| spell_is(&self.tables, &named.alias, index))
    }
}
