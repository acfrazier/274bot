use super::view_widget::{ChatQueryView, SideTabQueryView};
use super::{normalized, Query};
use crate::snapshot::WidgetView;

/// Side-tab filters plus the `widgets` sub-query (the m8aq
/// `SideTabQuery`).
pub trait SideTabQueryExt<'a, T> {
    fn with_index(&mut self, indexes: &[i32]) -> &mut Self;
    fn with_root_component_id(&mut self, component_ids: &[i32]) -> &mut Self;
    fn available(&mut self) -> &mut Self;
    fn unavailable(&mut self) -> &mut Self;
    fn active(&mut self) -> &mut Self;
    fn inactive(&mut self) -> &mut Self;
    fn visible(&mut self) -> &mut Self;
    fn not_visible(&mut self) -> &mut Self;
    fn widgets(&self) -> Query<'_, WidgetView>;
}

impl<'a, T: SideTabQueryView> SideTabQueryExt<'a, T> for Query<'a, T> {
    fn with_index(&mut self, indexes: &[i32]) -> &mut Self {
        let indexes: Vec<i32> = indexes.to_vec();
        self.where_(move |v: &T| indexes.contains(&v.view_index()))
    }

    fn with_root_component_id(&mut self, component_ids: &[i32]) -> &mut Self {
        let component_ids: Vec<i32> = component_ids.to_vec();
        self.where_(move |v: &T| component_ids.contains(&v.view_root_component_id()))
    }

    fn available(&mut self) -> &mut Self {
        self.where_(|v: &T| v.view_available())
    }

    fn unavailable(&mut self) -> &mut Self {
        self.where_(|v: &T| !v.view_available())
    }

    fn active(&mut self) -> &mut Self {
        self.where_(|v: &T| v.view_active())
    }

    fn inactive(&mut self) -> &mut Self {
        self.where_(|v: &T| !v.view_active())
    }

    fn visible(&mut self) -> &mut Self {
        self.where_(|v: &T| v.view_visible())
    }

    fn not_visible(&mut self) -> &mut Self {
        self.where_(|v: &T| !v.view_visible())
    }

    fn widgets(&self) -> Query<'_, WidgetView> {
        let widgets: Vec<WidgetView> = self
            .results()
            .into_iter()
            .flat_map(|v| v.view_widgets().iter().cloned())
            .collect();
        Query::from_owned(widgets)
    }
}

/// Chat filters plus the sequence terminals (the m8aq `ChatQuery`).
pub trait ChatQueryExt<'a, T> {
    fn with_type_(&mut self, types: &[i32]) -> &mut Self;
    /// Chat lines whose username is one of `usernames` (case-insensitive).
    fn sent_by(&mut self, usernames: &[&str]) -> &mut Self;
    fn with_sender(&mut self) -> &mut Self;
    fn without_sender(&mut self) -> &mut Self;
    fn with_text(&mut self, texts: &[&str]) -> &mut Self;
    fn text_contains(&mut self, terms: &[&str]) -> &mut Self;
    fn text_matches<F>(&mut self, matcher: F) -> &mut Self
    where
        F: Fn(&str) -> bool + 'a;
    fn since(&mut self, sequence: i32) -> &mut Self;
    fn latest_sequence(&self) -> i32;
}

impl<'a, T: ChatQueryView> ChatQueryExt<'a, T> for Query<'a, T> {
    fn with_type_(&mut self, types: &[i32]) -> &mut Self {
        let types: Vec<i32> = types.to_vec();
        self.where_(move |v: &T| types.contains(&v.view_if_type()))
    }

    fn sent_by(&mut self, usernames: &[&str]) -> &mut Self {
        let wanted: Vec<String> = usernames.iter().map(|u| normalized(u)).collect();
        self.where_(move |v: &T| match v.view_username() {
            Some(u) => wanted.contains(&normalized(u)),
            None => false,
        })
    }

    fn with_sender(&mut self) -> &mut Self {
        self.where_(|v: &T| match v.view_username() {
            Some(u) => !u.trim().is_empty(),
            None => false,
        })
    }

    fn without_sender(&mut self) -> &mut Self {
        self.where_(|v: &T| match v.view_username() {
            Some(u) => u.trim().is_empty(),
            None => true,
        })
    }

    fn with_text(&mut self, texts: &[&str]) -> &mut Self {
        let wanted: Vec<String> = texts.iter().map(|t| normalized(t)).collect();
        self.where_(move |v: &T| wanted.contains(&normalized(v.view_text())))
    }

    fn text_contains(&mut self, terms: &[&str]) -> &mut Self {
        let wanted: Vec<String> = terms.iter().map(|t| normalized(t)).collect();
        self.where_(move |v: &T| {
            let text = normalized(v.view_text());
            for term in &wanted {
                if text.contains(term.as_str()) {
                    return true;
                }
            }
            false
        })
    }

    fn text_matches<F>(&mut self, matcher: F) -> &mut Self
    where
        F: Fn(&str) -> bool + 'a,
    {
        self.where_(move |v: &T| matcher(v.view_text()))
    }

    fn since(&mut self, sequence: i32) -> &mut Self {
        self.where_(move |v: &T| v.view_sequence() > sequence)
    }

    fn latest_sequence(&self) -> i32 {
        self.results()
            .into_iter()
            .map(|v| v.view_sequence())
            .max()
            .unwrap_or(0)
    }
}
