// Focused Client implementation slice.
use super::*;

fn iface_id_matches(component: Option<IfTypeView<'_>>, pred: &impl Fn(&IfType) -> bool) -> bool {
    component.is_some_and(|component| pred(&component))
}

impl Client {
    pub fn if_(&self, id: usize) -> Option<IfTypeView<'_>> {
        let base = self.ifaces.get(id).and_then(|o| o.as_deref())?;
        let ov: &IfTypeMut = match self.ifaces_mut.get(id).and_then(|o| o.as_deref()) {
            Some(ov) => ov,
            None => default_mut(),
        };
        Some(IfTypeView::new(base, ov))
    }

    pub fn iface_mut(&mut self, id: usize) -> Option<&mut IfTypeMut> {
        let slots = Arc::make_mut(&mut self.ifaces_mut);
        if slots.len() <= id {
            slots.resize(id + 1, None);
        }
        if slots[id].is_none() {
            slots[id] = Some(Arc::new(IfTypeMut::default()));
        }
        slots[id].as_mut().map(Arc::make_mut)
    }

    pub fn overlay_mut(&mut self, id: usize) -> Option<&mut IfTypeMut> {
        self.ifaces_mut.get(id).and_then(|o| o.as_ref())?;
        Arc::make_mut(&mut self.ifaces_mut)
            .get_mut(id)
            .and_then(|o| o.as_mut())
            .map(Arc::make_mut)
    }

    pub fn set_iface(&mut self, id: usize, com: IfType) {
        if self.ifaces.len() <= id {
            Arc::make_mut(&mut self.ifaces).resize(id + 1, None);
        }
        Arc::make_mut(&mut self.ifaces)[id] = Some(Box::new(com));
        self.set_iface_mut(id, IfTypeMut::default());
    }

    pub fn set_iface_mut(&mut self, id: usize, m: IfTypeMut) {
        let slots = Arc::make_mut(&mut self.ifaces_mut);
        if slots.len() <= id {
            slots.resize(id + 1, None);
        }
        slots[id] = Some(Arc::new(m));
    }

    pub fn iface_id(&self, pred: impl Fn(&IfType) -> bool) -> Option<usize> {
        let n = self.ifaces_len();
        (0..n).find(|&id| iface_id_matches(self.if_(id), &pred))
    }

    pub fn ifaces_len(&self) -> usize {
        self.ifaces.len().max(self.ifaces_mut.len())
    }

    pub fn ifaces_merged(&self) -> impl Iterator<Item = IfTypeView<'_>> {
        let n = self.ifaces_len();
        (0..n).filter_map(|id| self.if_(id))
    }
}
