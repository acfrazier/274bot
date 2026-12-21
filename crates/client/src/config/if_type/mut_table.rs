//! Sparse per-client interface overlay: a shared decode-time template plus
//! the few slots this client actually rewrote.
use std::collections::HashMap;
use std::sync::Arc;

use super::IfTypeMut;

/// Per-client `IfTypeMut` table. Reads fall through to the shared template;
/// a write copies only the one touched slot into `overrides`, so the
/// template `Vec` and every untouched slot stay shared between clients.
#[derive(Clone, Default)]
pub struct IfaceMutTable {
    base: Arc<Vec<Option<Arc<IfTypeMut>>>>,
    overrides: HashMap<usize, Arc<IfTypeMut>>,
    len: usize,
}

impl From<Arc<Vec<Option<Arc<IfTypeMut>>>>> for IfaceMutTable {
    fn from(base: Arc<Vec<Option<Arc<IfTypeMut>>>>) -> Self {
        Self {
            len: base.len(),
            base,
            overrides: HashMap::new(),
        }
    }
}

impl From<Vec<Option<Arc<IfTypeMut>>>> for IfaceMutTable {
    fn from(base: Vec<Option<Arc<IfTypeMut>>>) -> Self {
        Arc::new(base).into()
    }
}

impl IfaceMutTable {
    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The shared template this table reads through to.
    pub fn base(&self) -> &Arc<Vec<Option<Arc<IfTypeMut>>>> {
        &self.base
    }

    /// Number of slots this client has copied out of the shared template.
    pub fn override_count(&self) -> usize {
        self.overrides.len()
    }

    pub fn get(&self, id: usize) -> Option<&IfTypeMut> {
        self.get_arc(id).map(Arc::as_ref)
    }

    pub(crate) fn get_arc(&self, id: usize) -> Option<&Arc<IfTypeMut>> {
        self.overrides
            .get(&id)
            .or_else(|| self.base.get(id)?.as_ref())
    }

    /// Mutable access to an existing slot; `None` when the slot is empty.
    pub fn get_mut(&mut self, id: usize) -> Option<&mut IfTypeMut> {
        self.get_mut_if(id, |_| true)
    }

    /// Like [`Self::get_mut`], but returns `None` without copying the slot
    /// when `changed` reports the stored value already matches.
    pub fn get_mut_if(
        &mut self,
        id: usize,
        changed: impl FnOnce(&IfTypeMut) -> bool,
    ) -> Option<&mut IfTypeMut> {
        if changed(self.get(id)?) {
            Some(self.ensure_mut(id))
        } else {
            None
        }
    }

    /// Mutable access to a slot, creating a default overlay when empty.
    pub fn ensure_mut(&mut self, id: usize) -> &mut IfTypeMut {
        self.len = self.len.max(id + 1);
        let base = &self.base;
        let slot = self
            .overrides
            .entry(id)
            .or_insert_with(|| base.get(id).cloned().flatten().unwrap_or_default());
        Arc::make_mut(slot)
    }

    /// Like [`Self::ensure_mut`], but skips the copy when an existing slot
    /// already matches according to `changed`.
    pub fn ensure_mut_if(
        &mut self,
        id: usize,
        changed: impl FnOnce(&IfTypeMut) -> bool,
    ) -> Option<&mut IfTypeMut> {
        match self.get(id) {
            Some(current) if !changed(current) => None,
            _ => Some(self.ensure_mut(id)),
        }
    }

    pub fn set(&mut self, id: usize, value: IfTypeMut) {
        self.len = self.len.max(id + 1);
        self.overrides.insert(id, Arc::new(value));
    }

    /// Return an in-range slot to `initial`, dropping the override when
    /// `initial` is the shared template entry itself.
    pub fn restore(&mut self, id: usize, initial: Option<&Arc<IfTypeMut>>) {
        if id >= self.len {
            return;
        }
        let template = self.base.get(id).and_then(Option::as_ref);
        match initial {
            Some(initial) if !template.is_some_and(|t| Arc::ptr_eq(t, initial)) => {
                self.overrides.insert(id, Arc::clone(initial));
            }
            _ => {
                self.overrides.remove(&id);
            }
        }
    }

    /// Dense copy of the current table (shares every slot `Arc`).
    pub fn as_vec_snapshot(&self) -> Vec<Option<Arc<IfTypeMut>>> {
        (0..self.len).map(|id| self.get_arc(id).cloned()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn template() -> Arc<Vec<Option<Arc<IfTypeMut>>>> {
        Arc::new(vec![
            Some(Arc::new(IfTypeMut {
                text: "alice".into(),
                ..IfTypeMut::default()
            })),
            None,
            Some(Arc::new(IfTypeMut {
                hide: true,
                ..IfTypeMut::default()
            })),
        ])
    }

    #[test]
    fn ifaces_slot_write_copies_one_slot_and_never_the_template() {
        let base = template();
        let slot_arc = Arc::clone(base[2].as_ref().unwrap());
        let mut table = IfaceMutTable::from(Arc::clone(&base));
        let mut other = table.clone();
        let base_refs = Arc::strong_count(&base);

        table.get_mut(2).unwrap().hide = false;

        assert_eq!(Arc::strong_count(&base), base_refs);
        assert!(Arc::ptr_eq(table.base(), &base));
        assert_eq!(table.override_count(), 1);
        assert!(!table.get(2).unwrap().hide);
        assert!(other.get(2).unwrap().hide);
        assert!(slot_arc.hide);
        assert_eq!(table.get(0).unwrap().text, "alice");
        assert!(table.get_mut(1).is_none());
        assert_eq!(table.override_count(), 1);
        assert!(other.get_mut_if(2, |m| !m.hide).is_none());
        assert_eq!(other.override_count(), 0);
    }

    #[test]
    fn ifaces_ensure_grows_and_restore_drops_template_override() {
        let base = template();
        let mut table = IfaceMutTable::from(Arc::clone(&base));
        table.ensure_mut(5).text = "bob".into();
        assert_eq!(table.len(), 6);
        assert_eq!(table.get(5).unwrap().text, "bob");
        assert!(table.get(4).is_none());

        table.get_mut(0).unwrap().text = "carol".into();
        table.restore(0, base[0].as_ref());
        assert_eq!(table.get(0).unwrap().text, "alice");
        assert_eq!(table.override_count(), 1);

        let snapshot = table.as_vec_snapshot();
        assert_eq!(snapshot.len(), 6);
        assert!(Arc::ptr_eq(
            snapshot[2].as_ref().unwrap(),
            base[2].as_ref().unwrap()
        ));
    }
}
