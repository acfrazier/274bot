use super::view_widget::WidgetQueryView;
use super::{normalized, Query};
use crate::snapshot::{ItemView, WidgetRoot};

/// Widget filters (the m8aq `WidgetQuery`). Item-bearing accessors live in
/// [`WidgetItemQueryExt`].
pub trait WidgetQueryExt<'a, T> {
    fn with_component_id(&mut self, component_ids: &[i32]) -> &mut Self;
    fn with_layer_id(&mut self, layer_ids: &[i32]) -> &mut Self;
    fn with_parent_id(&mut self, parent_ids: &[i32]) -> &mut Self;
    fn with_root_component_id(&mut self, root_component_ids: &[i32]) -> &mut Self;
    fn with_root(&mut self, roots: &[WidgetRoot]) -> &mut Self;
    fn with_type_(&mut self, types: &[i32]) -> &mut Self;
    fn with_button_type(&mut self, button_types: &[i32]) -> &mut Self;
    fn with_client_code(&mut self, client_codes: &[i32]) -> &mut Self;
    fn with_button_text(&mut self, texts: &[&str]) -> &mut Self;
    fn with_target_base(&mut self, targets: &[&str]) -> &mut Self;
    fn with_model_object_id(&mut self, item_ids: &[i32]) -> &mut Self;
    fn bound_to_varp(&mut self, varp: i32, value: Option<i32>) -> &mut Self;
    fn hidden(&mut self) -> &mut Self;
    fn not_hidden(&mut self) -> &mut Self;
    fn with_text(&mut self, texts: &[&str]) -> &mut Self;
    fn text_contains(&mut self, terms: &[&str]) -> &mut Self;
    fn text_matches<F>(&mut self, matcher: F) -> &mut Self
    where
        F: Fn(&str) -> bool + 'a;
    fn with_action(&mut self, actions: &[&str]) -> &mut Self;
}

/// Item-bearing widget filters plus the `items` sub-query (the m8aq
/// `WidgetQuery` item accessors).
pub trait WidgetItemQueryExt<'a, T>: WidgetQueryExt<'a, T> {
    fn with_item_id(&mut self, item_ids: &[i32]) -> &mut Self;
    fn with_any_item(&mut self) -> &mut Self;
    fn with_item_action(&mut self, actions: &[&str]) -> &mut Self;
    fn items(&self) -> Query<'_, ItemView>;
}

impl<'a, T: WidgetQueryView> WidgetQueryExt<'a, T> for Query<'a, T> {
    fn with_component_id(&mut self, component_ids: &[i32]) -> &mut Self {
        let component_ids: Vec<i32> = component_ids.to_vec();
        self.where_(move |v: &T| component_ids.contains(&v.view_component_id()))
    }

    fn with_layer_id(&mut self, layer_ids: &[i32]) -> &mut Self {
        let layer_ids: Vec<i32> = layer_ids.to_vec();
        self.where_(move |v: &T| layer_ids.contains(&v.view_layer_id()))
    }

    fn with_parent_id(&mut self, parent_ids: &[i32]) -> &mut Self {
        let parent_ids: Vec<i32> = parent_ids.to_vec();
        self.where_(move |v: &T| parent_ids.contains(&v.view_parent_id()))
    }

    fn with_root_component_id(&mut self, root_component_ids: &[i32]) -> &mut Self {
        let root_component_ids: Vec<i32> = root_component_ids.to_vec();
        self.where_(move |v: &T| root_component_ids.contains(&v.view_root_component_id()))
    }

    fn with_root(&mut self, roots: &[WidgetRoot]) -> &mut Self {
        let roots: Vec<WidgetRoot> = roots.to_vec();
        self.where_(move |v: &T| roots.contains(&v.view_root()))
    }

    fn with_type_(&mut self, types: &[i32]) -> &mut Self {
        let types: Vec<i32> = types.to_vec();
        self.where_(move |v: &T| types.contains(&v.view_if_type()))
    }

    fn with_button_type(&mut self, button_types: &[i32]) -> &mut Self {
        let button_types: Vec<i32> = button_types.to_vec();
        self.where_(move |v: &T| button_types.contains(&v.view_button_type()))
    }

    fn with_client_code(&mut self, client_codes: &[i32]) -> &mut Self {
        let client_codes: Vec<i32> = client_codes.to_vec();
        self.where_(move |v: &T| client_codes.contains(&v.view_client_code()))
    }

    fn with_button_text(&mut self, texts: &[&str]) -> &mut Self {
        let wanted: Vec<String> = texts.iter().map(|t| normalized(t)).collect();
        self.where_(move |v: &T| match v.view_button_text() {
            Some(t) => wanted.contains(&normalized(t)),
            None => false,
        })
    }

    fn with_target_base(&mut self, targets: &[&str]) -> &mut Self {
        let wanted: Vec<String> = targets.iter().map(|t| normalized(t)).collect();
        self.where_(move |v: &T| match v.view_target_base() {
            Some(t) => wanted.contains(&normalized(t)),
            None => false,
        })
    }

    fn with_model_object_id(&mut self, item_ids: &[i32]) -> &mut Self {
        let item_ids: Vec<i32> = item_ids.to_vec();
        self.where_(move |v: &T| v.view_model_type() == 4 && item_ids.contains(&v.view_model_id()))
    }

    fn bound_to_varp(&mut self, varp: i32, value: Option<i32>) -> &mut Self {
        self.where_(move |v: &T| {
            for b in v.view_varp_bindings() {
                if b.varp == varp && (value.is_none() || b.value == value) {
                    return true;
                }
            }
            false
        })
    }

    fn hidden(&mut self) -> &mut Self {
        self.where_(|v: &T| v.view_hidden())
    }

    fn not_hidden(&mut self) -> &mut Self {
        self.where_(|v: &T| !v.view_hidden())
    }

    fn with_text(&mut self, texts: &[&str]) -> &mut Self {
        let wanted: Vec<String> = texts.iter().map(|t| normalized(t)).collect();
        self.where_(move |v: &T| {
            for text in v.view_text().into_iter().chain(v.view_alternate_text()) {
                if wanted.contains(&normalized(text)) {
                    return true;
                }
            }
            false
        })
    }

    fn text_contains(&mut self, terms: &[&str]) -> &mut Self {
        let wanted: Vec<String> = terms.iter().map(|t| normalized(t)).collect();
        self.where_(move |v: &T| {
            let texts: Vec<&str> = v
                .view_text()
                .into_iter()
                .chain(v.view_alternate_text())
                .collect();
            for t in &texts {
                for term in &wanted {
                    if normalized(t).contains(term.as_str()) {
                        return true;
                    }
                }
            }
            false
        })
    }

    fn text_matches<F>(&mut self, matcher: F) -> &mut Self
    where
        F: Fn(&str) -> bool + 'a,
    {
        self.where_(move |v: &T| {
            v.view_text().is_some_and(&matcher) || v.view_alternate_text().is_some_and(&matcher)
        })
    }

    fn with_action(&mut self, actions: &[&str]) -> &mut Self {
        let wanted: Vec<String> = actions.iter().map(|a| normalized(a)).collect();
        self.where_(move |v: &T| {
            for a in v.view_actions() {
                if let Some(a) = a.as_deref() {
                    if wanted.contains(&normalized(a)) {
                        return true;
                    }
                }
            }
            false
        })
    }
}

impl<'a, T: WidgetQueryView> WidgetItemQueryExt<'a, T> for Query<'a, T> {
    fn with_item_id(&mut self, item_ids: &[i32]) -> &mut Self {
        let item_ids: Vec<i32> = item_ids.to_vec();
        self.where_(move |v: &T| {
            for item in v.view_items() {
                if item_ids.contains(&item.def.id) {
                    return true;
                }
            }
            false
        })
    }

    fn with_any_item(&mut self) -> &mut Self {
        self.where_(|v: &T| !v.view_items().is_empty())
    }

    fn with_item_action(&mut self, actions: &[&str]) -> &mut Self {
        let wanted: Vec<String> = actions.iter().map(|a| normalized(a)).collect();
        self.where_(move |v: &T| {
            for item in v.view_items() {
                for a in &item.actions {
                    if let Some(a) = a.as_deref() {
                        if wanted.contains(&normalized(a)) {
                            return true;
                        }
                    }
                }
            }
            false
        })
    }

    fn items(&self) -> Query<'_, ItemView> {
        let items: Vec<ItemView> = self
            .results()
            .into_iter()
            .flat_map(|v| v.view_items().iter().cloned())
            .collect();
        Query::from_owned(items)
    }
}
