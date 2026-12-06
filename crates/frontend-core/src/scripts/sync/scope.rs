use serde_json::{Map, Value};

use super::{NOT_LOADED, UNASSIGNED, UNAVAILABLE};

/// A prepared sync, frozen for confirmation.
#[derive(Debug, PartialEq)]
pub struct SyncScope {
    pub(crate) source: String,
    /// Canonical card identity the bag belongs to.
    pub(crate) card: String,
    pub(crate) card_name: String,
    /// Wall members assigned the same card when prepared.
    pub(crate) targets: Vec<String>,
    /// Other wall members, with the reason each is skipped.
    pub(crate) skipped: Vec<(String, String)>,
    /// The source's overrides bag copied to every target.
    pub(crate) overrides: Map<String, Value>,
    pub(crate) selection: script::ScriptSel,
    /// Per-target fields kept locally, published before any preparation/save.
    pub(crate) excluded: Vec<(String, Vec<String>)>,
    /// Set when the scope is narrowed to the marked rows: how many other
    /// wall members are left unchanged because they are not marked.
    pub(crate) unmarked: Option<usize>,
    /// Marked unassigned targets: Apply assigns this card as it copies.
    pub(crate) assigning: Vec<String>,
    /// Per-account fields every compiled target keeps; empty for JS cards.
    pub(crate) excluded_fields: Vec<String>,
    pub(crate) field: Option<String>,
    /// A planned copy's targets, frozen with the plan: identity and the
    /// name at plan time. Apply writes each through its identity (under its
    /// current name), skips one gone since or still saving, and writes no
    /// other row.
    pub(crate) frozen: Option<Vec<(crate::selection::ProfileIdentity, String)>>,
    pub(crate) prompt: String,
}

/// `name (reason)` for the first few rows, then `+N more`.
fn named_reasons(rows: &[(String, String)]) -> String {
    const SHOWN: usize = 4;
    let mut text = rows
        .iter()
        .take(SHOWN)
        .map(|(name, reason)| format!("{name} ({reason})"))
        .collect::<Vec<_>>()
        .join(", ");
    if rows.len() > SHOWN {
        text.push_str(&format!(" +{} more", rows.len() - SHOWN));
    }
    text
}

impl SyncScope {
    /// The confirmation line: card, source and frozen scope.
    pub fn prompt(&self) -> &str {
        &self.prompt
    }

    /// Profile whose parameters are copied.
    pub fn source(&self) -> &str {
        &self.source
    }

    /// Canonical card identity the bag belongs to.
    pub fn card(&self) -> &str {
        &self.card
    }

    /// Display name of the card.
    pub fn card_name(&self) -> &str {
        &self.card_name
    }

    /// Wall members assigned the same card when prepared.
    pub fn targets(&self) -> &[String] {
        &self.targets
    }

    /// Other wall members, with the reason each is skipped.
    pub fn skipped(&self) -> &[(String, String)] {
        &self.skipped
    }

    /// The source's overrides bag copied to every target.
    pub fn overrides(&self) -> &Map<String, Value> {
        &self.overrides
    }

    /// Marked unassigned targets: Apply assigns this card as it copies.
    pub fn assigning(&self) -> &[String] {
        &self.assigning
    }

    /// Unmarked members left unchanged, when the scope was marked-only.
    pub fn unmarked(&self) -> Option<usize> {
        self.unmarked
    }

    /// Narrow the scope to the marked rows (`marked`: every marked profile
    /// name; `gone`: marks whose profile no longer exists). Unmarked members
    /// drop out and are only counted; a marked row that cannot take the copy
    /// (another card, not loaded, gone) stays in `skipped` with its reason,
    /// so every marked row is named exactly once. Unassigned marked members
    /// are promoted from skipped into targets: Apply assigns them this card,
    /// and the confirmation says so.
    pub(super) fn restrict_to_marked(&mut self, marked: &[String], gone: Vec<String>) {
        let others = self.targets.len() + self.skipped.len();
        self.targets.retain(|target| marked.contains(target));
        self.skipped.retain(|(member, _)| marked.contains(member));
        self.unmarked = Some(others - self.targets.len() - self.skipped.len());
        let mut assigning = take_unassigned(&mut self.skipped);
        for name in &assigning {
            if !self.targets.contains(name) {
                self.targets.push(name.clone());
            }
        }
        self.targets.sort();
        assigning.sort();
        self.assigning = assigning;
        self.refresh_excluded();
        note_unlisted_marked(self, marked);
        self.skipped.extend(
            gone.into_iter()
                .map(|profile| (profile, UNAVAILABLE.to_string())),
        );
        self.skipped.sort();
        self.refresh_marked_prompt();
    }

    /// Keep only `shown` (the frozen loaded shown rows of a no-marks
    /// fleet copy). Unlike [`Self::restrict_to_marked`], an unassigned
    /// member stays skipped: the no-marks scope never assigns the card.
    pub(super) fn restrict_to_shown(&mut self, shown: &[String]) {
        let others = self.targets.len() + self.skipped.len();
        self.targets.retain(|target| shown.contains(target));
        self.skipped.retain(|(member, _)| shown.contains(member));
        self.unmarked = Some(others - self.targets.len() - self.skipped.len());
        self.refresh_excluded();
        self.refresh_marked_prompt();
    }

    fn refresh_excluded(&mut self) {
        if self.excluded_fields.is_empty() {
            self.excluded.clear();
            return;
        }
        self.excluded = self
            .targets
            .iter()
            .map(|target| (target.clone(), self.excluded_fields.clone()))
            .collect();
    }

    fn refresh_marked_prompt(&mut self) {
        let mut prompt = if self.assigning.is_empty() {
            format!(
                "Copy {} parameters from {} to {} marked same-card bot(s)",
                self.card_name,
                self.source,
                self.targets.len(),
            )
        } else if self.assigning.len() == self.targets.len() {
            format!(
                "Assign {} to {} bot(s) and copy its settings from {}",
                self.card_name,
                self.assigning.len(),
                self.source,
            )
        } else {
            format!(
                "Assign {} to {} bot(s) and copy its settings from {} to {} marked bot(s)",
                self.card_name,
                self.assigning.len(),
                self.source,
                self.targets.len(),
            )
        };
        if self.skipped.is_empty() {
            prompt.push('.');
        } else {
            prompt.push_str(&format!(
                "; {} marked bot(s) skipped: {}.",
                self.skipped.len(),
                named_reasons(&self.skipped)
            ));
        }
        if let Some(unmarked) = self.unmarked.filter(|n| *n > 0) {
            prompt.push_str(&format!(" {unmarked} unmarked bot(s) left unchanged."));
        }
        append_preserved(&mut prompt, &self.excluded);
        self.prompt = prompt;
    }
}

pub(super) fn append_preserved(prompt: &mut String, excluded: &[(String, Vec<String>)]) {
    for (target, fields) in excluded {
        prompt.push_str(&format!(" {target}: preserve {}.", fields.join(", ")));
    }
}

fn take_unassigned(skipped: &mut Vec<(String, String)>) -> Vec<String> {
    let mut assigning = Vec::new();
    skipped.retain(|(member, reason)| {
        if reason == UNASSIGNED {
            assigning.push(member.clone());
            false
        } else {
            true
        }
    });
    assigning
}

fn note_unlisted_marked(scope: &mut SyncScope, marked: &[String]) {
    for name in marked {
        let listed = *name == scope.source
            || scope.targets.contains(name)
            || scope.skipped.iter().any(|(member, _)| member == name);
        if !listed {
            scope.skipped.push((name.clone(), NOT_LOADED.to_string()));
        }
    }
}
