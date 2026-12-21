// Focused Client implementation slice.
use super::*;

fn iface_id_matches(component: Option<IfTypeView<'_>>, pred: &impl Fn(&IfType) -> bool) -> bool {
    component.is_some_and(|component| pred(&component))
}

impl Client {
    pub fn if_(&self, id: usize) -> Option<IfTypeView<'_>> {
        let base = self.ifaces.get(id).and_then(|o| o.as_deref())?;
        let ov = self.ifaces_mut.get(id).unwrap_or_else(|| default_mut());
        Some(IfTypeView::new(base, ov))
    }

    pub fn iface_mut(&mut self, id: usize) -> Option<&mut IfTypeMut> {
        Some(self.ifaces_mut.ensure_mut(id))
    }

    pub fn overlay_mut(&mut self, id: usize) -> Option<&mut IfTypeMut> {
        self.ifaces_mut.get_mut(id)
    }

    pub fn set_iface(&mut self, id: usize, com: IfType) {
        if self.ifaces.len() <= id {
            Arc::make_mut(&mut self.ifaces).resize(id + 1, None);
        }
        Arc::make_mut(&mut self.ifaces)[id] = Some(Box::new(com));
        self.set_iface_mut(id, IfTypeMut::default());
    }

    pub fn set_iface_mut(&mut self, id: usize, m: IfTypeMut) {
        self.ifaces_mut.set(id, m);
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

#[cfg(test)]
mod tests {
    use super::*;

    const LAYER: usize = 10;
    const CHILDREN: [i32; 3] = [11, 12, 13];

    fn layer_client(
        animated: Option<(usize, i32, i32)>,
    ) -> (
        Client,
        Arc<Vec<Option<Arc<IfTypeMut>>>>,
        crate::test_support::IsolatedEnvironment,
    ) {
        let (mut client, environment) = crate::client::test_support::isolated_client(
            ClientConfig {
                host: String::new(),
                port: 0,
                cache_dir: String::new(),
                members: true,
                lowmem: false,
            },
            ClientRevision::R274,
        );
        let mut decode = vec![None; 14];
        decode[LAYER] = Some(Box::new(IfType {
            id: LAYER as i32,
            children: Some(CHILDREN.to_vec()),
            ..IfType::default()
        }));
        let mut template = vec![None; 14];
        template[LAYER] = Some(Arc::new(IfTypeMut::default()));
        for child in CHILDREN {
            decode[child as usize] = Some(Box::new(IfType {
                id: child,
                layer_id: LAYER as i32,
                r#type: ComponentType::TYPE_MODEL,
                ..IfType::default()
            }));
            template[child as usize] = Some(Arc::new(IfTypeMut::default()));
        }
        if let Some((id, anim_frame, anim_cycle)) = animated {
            template[id] = Some(Arc::new(IfTypeMut {
                anim_frame,
                anim_cycle,
                ..IfTypeMut::default()
            }));
        }
        let template = Arc::new(template);
        client.ifaces = Arc::new(decode);
        client.ifaces_mut = Arc::clone(&template).into();
        (client, template, environment)
    }

    #[test]
    fn ifaces_anim_reset_on_idle_layer_copies_nothing() {
        let (mut client, template, _environment) = layer_client(None);
        let template_refs = Arc::strong_count(&template);

        client.if_anim_reset(LAYER as i32);

        assert_eq!(client.ifaces_mut.override_count(), 0);
        assert_eq!(Arc::strong_count(&template), template_refs);
        assert!(Arc::ptr_eq(client.ifaces_mut.base(), &template));
    }

    #[test]
    fn ifaces_anim_reset_zeroes_only_the_animated_child() {
        let (mut client, template, _environment) = layer_client(Some((12, 7, 3)));

        client.if_anim_reset(LAYER as i32);

        let reset = client.ifaces_mut.get(12).unwrap();
        assert_eq!((reset.anim_frame, reset.anim_cycle), (0, 0));
        assert_eq!(client.ifaces_mut.override_count(), 1);
        let shared = template[12].as_ref().unwrap();
        assert_eq!((shared.anim_frame, shared.anim_cycle), (7, 3));
    }
}
