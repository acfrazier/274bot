use super::{failure, ActionError, ClientRevision};
use api::quest_facts::QuestFacts;
use api::snapshot::{SnapshotView, WidgetRoot};
use std::{ops::RangeInclusive, sync::Arc};

#[cfg(test)]
#[path = "layout_tests.rs"]
mod layout_tests;

pub const ROOT_289: i32 = 8134;
pub const TITLE_289: i32 = 8144;

pub(super) struct JournalLayout {
    revision: ClientRevision,
    pub(super) root: i32,
    pub(super) title: i32,
    buttons: &'static [(&'static str, i32)],
    body: &'static [RangeInclusive<i32>],
}

// 377 interface.pack:7219-7234,8020-8081,12060-12109; quest_journal.rs2:1-105 skips control 8146.
const LAYOUTS: &[JournalLayout] = &[
    JournalLayout {
        revision: ClientRevision::R289,
        root: ROOT_289,
        title: TITLE_289,
        buttons: &[],
        body: &[],
    },
    JournalLayout {
        revision: ClientRevision::R377,
        root: 8134,
        title: 8144,
        buttons: &[
            ("cook", 7333),
            ("demon", 7334),
            ("runemysteries", 7335),
            ("gobdip", 7338),
            ("romeojuliet", 7343),
            ("sheep", 7344),
            ("squire", 7346),
            ("vampire", 7347),
            ("hetty", 7348),
        ],
        body: &[8145..=8145, 8147..=8195, 12174..=12223],
    },
];

fn unavailable(reason: &str) -> ActionError {
    ActionError::Unavailable(Arc::from(reason))
}

pub(super) fn layout_for(revision: ClientRevision) -> Result<&'static JournalLayout, ActionError> {
    LAYOUTS
        .iter()
        .find(|layout| layout.revision == revision)
        .ok_or_else(|| unavailable("journal interface unavailable for selected revision"))
}

impl JournalLayout {
    pub(super) fn admit(&self, quest: &QuestFacts) -> Result<Option<i32>, ActionError> {
        if self.buttons.is_empty() {
            return Ok(None);
        }
        let selected = api::game_data::for_revision(self.revision)
            .map_err(|_| unavailable("selected 377 journal game data unavailable"))?;
        let missing = || unavailable("selected 377 journal quest identity unavailable");
        let identity = selected.quest_identity().ok_or_else(missing)?;
        let row = identity
            .rows
            .iter()
            .find(|row| row.id == quest.id.0.as_ref())
            .ok_or_else(missing)?;
        if row.display != quest.display.as_ref()
            || row.journal_title.as_deref() != quest.journal_title.as_deref()
            || row.component != quest.component_name.as_ref()
        {
            return Err(unavailable("selected 377 journal quest identity mismatch"));
        }
        self.buttons
            .iter()
            .find(|(component, _)| *component == row.component)
            .map(|(_, id)| Some(*id))
            .ok_or_else(|| unavailable("selected 377 journal quest button table unavailable"))
    }

    pub(super) fn with_lines<'a, T>(
        &self,
        snapshot: SnapshotView<'a>,
        mut page_lines: impl Iterator<Item = &'a str>,
        read: impl FnOnce(&mut dyn Iterator<Item = &'a str>) -> T,
    ) -> Result<T, ActionError> {
        if self.body.is_empty() {
            return Ok(read(&mut page_lines));
        }
        let widgets = snapshot
            .widgets()
            .ok_or_else(|| failure("selected 377 journal widgets unavailable"))?;
        let components = widgets.value.iter().filter_map(|widget| {
            (widget.root == WidgetRoot::Main
                && widget.root_component_id == self.root
                && !widget.hidden)
                .then_some((widget.component_id, widget.type_, widget.text.as_deref()))
        });
        let lines = self.ordered_lines(components)?;
        Ok(read(
            &mut lines.into_iter().flatten().filter(|line| !line.is_empty()),
        ))
    }

    fn line_index(&self, component: i32) -> Option<usize> {
        let mut offset = 0;
        for range in self.body {
            if range.contains(&component) {
                return Some(offset + (component - range.start()) as usize);
            }
            offset += (range.end() - range.start() + 1) as usize;
        }
        None
    }

    fn ordered_lines<'a>(
        &self,
        components: impl Iterator<Item = (i32, i32, Option<&'a str>)>,
    ) -> Result<[Option<&'a str>; 100], ActionError> {
        let mut lines = [None; 100];
        for (component, kind, text) in components {
            let Some(index) = self.line_index(component) else {
                continue;
            };
            if lines[index].is_some() {
                return Err(failure("selected 377 journal body component ambiguous"));
            }
            if kind != 4 {
                return Err(failure("selected 377 journal body is not a text component"));
            }
            lines[index] = Some(text.unwrap_or(""));
        }
        if let Some(id) = lines
            .iter()
            .position(Option::is_none)
            .and_then(|index| self.body.iter().cloned().flatten().nth(index))
        {
            return Err(ActionError::Failed(Arc::from(format!(
                "selected 377 journal body component {id} unavailable"
            ))));
        }
        Ok(lines)
    }
}
