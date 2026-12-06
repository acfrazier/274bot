//! The fleet view model's rebuild and mutators: the once-per-frame
//! `refresh` that follows the core, the universe's rebuild loops, the
//! shown-row and count recomputation, the mark mutators, and the card
//! and filter commits.

use crate::command::FleetOrder;
use crate::selection::ProfileIdentity;
use crate::views::FleetRow;

use super::card::{CardChoice, FleetCard};
use super::filter::fill_visible_row_indices;
use super::marks::{FleetMarkCounts, MarkOp};
use super::model::FleetModel;

impl FleetModel {
    /// Bring the card label up to date with the focused bot's heading
    /// (call once per frame; it borrows and compares until an input
    /// changed, then rebuilds the label in its own buffer), and borrow it.
    pub fn sync_card_label<Io>(
        &mut self,
        scripts: &crate::scripts::Scripts,
        core: &crate::OperatorSession<Io>,
    ) -> &str {
        let focused = core.selected();
        let (heading, pending) = match (self.card.choice(), focused) {
            (CardChoice::Focused, Some(name)) => (
                scripts.heading_label(core, name),
                scripts.heading_is_pending(core, name),
            ),
            _ => (None, false),
        };
        self.card_label.sync(&self.card, focused, heading, pending);
        &self.card_label.text
    }

    /// The card label as of the last [`FleetModel::sync_card_label`].
    pub fn card_label(&self) -> &str {
        &self.card_label.text
    }

    /// Follow the core: rebuild the universe when the projected rows or the
    /// vault's profiles moved since the last call. Returns whether it did.
    /// Cheap when nothing moved (two integer comparisons), so a front end
    /// calls it once per frame.
    pub fn refresh<Io>(&mut self, session: &crate::OperatorSession<Io>) -> bool {
        let view = session.fleet_view();
        let seen = (view.rows_generation(), session.profiles_generation());
        if self.seen == Some(seen) {
            return false;
        }
        self.seen = Some(seen);
        let projected = view.rows();
        let mut placed = std::mem::take(&mut self.placed);
        placed.clear();
        placed.resize(projected.len(), false);
        let mut len = 0;
        // The saved Load order: a loaded profile takes its projected row,
        // the others an unloaded row. The members follow the same order,
        // so the projected row is usually the next one.
        let mut hint = 0;
        self.place_order_rows(session, projected, &mut placed, &mut len, &mut hint);
        // A loaded slot the order lacks (no vault row): last, in load
        // order.
        self.place_orphan_slots(session, projected, &placed, &mut len);
        self.placed = placed;
        // A vault profile the order does not hold yet (the session
        // reconciles at its next poll).
        self.place_extra_profiles(session, &mut len);
        self.rows.truncate(len);
        self.ids.truncate(len);
        self.universe_changed();
        true
    }

    /// The saved Load order loop of [`FleetModel::refresh`]: a loaded
    /// profile takes its projected row, the others an unloaded row.
    fn place_order_rows<Io>(
        &mut self,
        session: &crate::OperatorSession<Io>,
        projected: &[FleetRow],
        placed: &mut [bool],
        len: &mut usize,
        hint: &mut usize,
    ) {
        for name in session.profile_order().names() {
            let loaded = match projected.get(*hint) {
                Some(row) if row.name() == name.as_str() => Some(*hint),
                _ => projected.iter().position(|row| row.name() == name.as_str()),
            };
            if let Some(index) = loaded.filter(|&index| !placed[index]) {
                placed[index] = true;
                *hint = index + 1;
                let row = &projected[index];
                let identity = session.profile_identity_or_synthetic(name);
                self.put_row(
                    *len,
                    identity,
                    |dest| dest.copy_from(row),
                    || row.snapshot(),
                );
                *len += 1;
            } else if let Some(profile) = session.profile(name) {
                let identity = ProfileIdentity::uid(profile.uid());
                self.put_row(
                    *len,
                    identity,
                    |dest| dest.reset_unloaded(name),
                    || FleetRow::for_profile(name.as_str()),
                );
                *len += 1;
            }
        }
    }

    /// The orphan-slot loop of [`FleetModel::refresh`]: a loaded slot the
    /// order lacks (no vault row) goes last, in load order.
    fn place_orphan_slots<Io>(
        &mut self,
        session: &crate::OperatorSession<Io>,
        projected: &[FleetRow],
        placed: &[bool],
        len: &mut usize,
    ) {
        for (index, row) in projected.iter().enumerate() {
            if !placed[index] {
                let identity = session.profile_identity_or_synthetic(row.name());
                self.put_row(
                    *len,
                    identity,
                    |dest| dest.copy_from(row),
                    || row.snapshot(),
                );
                *len += 1;
            }
        }
    }

    /// The extra-profile loop of [`FleetModel::refresh`]: a vault profile
    /// the order does not hold yet (the session reconciles at its next
    /// poll) goes last.
    fn place_extra_profiles<Io>(&mut self, session: &crate::OperatorSession<Io>, len: &mut usize) {
        self.scratch.clear();
        self.scratch.extend_from_slice(&self.ids[..*len]);
        self.scratch.sort_unstable();
        let ordered = *len;
        for profile in session.profiles() {
            let identity = ProfileIdentity::uid(profile.uid());
            if self.scratch[..ordered].binary_search(&identity).is_ok() {
                continue;
            }
            let name = profile.username();
            self.put_row(
                *len,
                identity,
                |dest| dest.reset_unloaded(name),
                || FleetRow::for_profile(name),
            );
            *len += 1;
        }
    }

    /// Write row `index` of the rebuilt universe, reusing the old row's
    /// buffers when there is one.
    fn put_row(
        &mut self,
        index: usize,
        identity: ProfileIdentity,
        reuse: impl FnOnce(&mut FleetRow),
        fresh: impl FnOnce() -> FleetRow,
    ) {
        match self.rows.get_mut(index) {
            Some(dest) => {
                reuse(dest);
                self.ids[index] = identity;
            }
            None => {
                self.rows.push(fresh());
                self.ids.push(identity);
            }
        }
    }

    /// The universe was rebuilt: drop marks of identities that left it,
    /// then recompute the shown rows.
    pub(super) fn universe_changed(&mut self) {
        self.rows_generation = self.rows_generation.wrapping_add(1);
        if !self.marks.is_empty() {
            self.scratch.clear();
            self.scratch.extend_from_slice(&self.ids);
            self.scratch.sort_unstable();
            self.marks.retain_sorted(&self.scratch);
        }
        self.reshow();
    }

    /// Recompute the shown rows and the counts.
    fn reshow(&mut self) {
        fill_visible_row_indices(
            &self.rows,
            self.filter.text(),
            self.filter.order(),
            &mut self.shown,
        );
        self.shown_flags.clear();
        self.shown_flags.resize(self.rows.len(), false);
        for &index in &self.shown {
            self.shown_flags[index] = true;
        }
        self.recount();
    }

    /// Recompute the counts and move the generation.
    fn recount(&mut self) {
        let mut counts = FleetMarkCounts {
            rows: self.rows.len(),
            shown: self.shown.len(),
            ..FleetMarkCounts::default()
        };
        for (index, row) in self.rows.iter().enumerate() {
            let shown = self.shown_flags[index];
            let marked = self.marks.contains(self.ids[index]);
            counts.marked += usize::from(marked);
            counts.shown_marked += usize::from(marked && shown);
            counts.shown_loaded += usize::from(shown && row.loaded());
            counts.shown_unloaded += usize::from(shown && !row.loaded());
        }
        self.counts = counts;
        self.generation = self.generation.wrapping_add(1);
    }

    pub(crate) fn set_mark(&mut self, identity: ProfileIdentity, marked: bool) {
        if self.marks.contains(identity) != marked {
            self.marks.set(identity, marked);
            self.recount();
        }
    }

    pub(crate) fn mark_all(&mut self, identities: impl IntoIterator<Item = ProfileIdentity>) {
        let before = self.marks.len();
        self.marks.mark_all(identities);
        if self.marks.len() != before {
            self.recount();
        }
    }

    pub(crate) fn clear_marks(&mut self) {
        if !self.marks.is_empty() {
            self.marks.clear();
            self.recount();
        }
    }

    /// Drop a deleted profile's mark. Returns whether a mark was removed.
    pub(crate) fn remove_mark(&mut self, identity: ProfileIdentity) -> bool {
        let removed = self.marks.remove(identity);
        if removed {
            self.recount();
        }
        removed
    }

    /// Apply a mark operation to the shown rows (hidden rows keep their
    /// marks). Returns how many marks changed.
    pub(crate) fn apply_mark_op(&mut self, op: MarkOp) -> usize {
        let mut changed = 0;
        for &index in &self.shown {
            let identity = self.ids[index];
            let marked = self.marks.contains(identity);
            let want = match op {
                MarkOp::Shown => true,
                MarkOp::UnmarkShown => false,
                MarkOp::InvertShown => !marked,
                MarkOp::Where(predicate) => {
                    if !predicate.matches(&self.rows[index]) {
                        continue;
                    }
                    true
                }
            };
            if want != marked {
                self.marks.set(identity, want);
                changed += 1;
            }
        }
        if changed > 0 {
            self.recount();
        }
        changed
    }

    /// Stage the card the next [`crate::OperatorCommand::SetFleetCard`]
    /// commits.
    pub fn stage_card(&mut self, card: FleetCard) {
        self.staged_card = Some(card);
    }

    /// Commit the staged card: `None` when nothing was staged, else
    /// whether the card changed.
    pub(crate) fn commit_card(&mut self) -> Option<bool> {
        let card = self.staged_card.take()?;
        if card == self.card {
            return Some(false);
        }
        self.card = card;
        self.card_label.key = None;
        self.generation = self.generation.wrapping_add(1);
        Some(true)
    }

    /// Commit the staged filter text: `false` when it was already the
    /// filter.
    pub(crate) fn commit_filter(&mut self) -> bool {
        let changed = self.filter.commit();
        if changed {
            self.reshow();
        }
        changed
    }

    pub(crate) fn set_order(&mut self, order: FleetOrder) -> bool {
        let changed = self.filter.set_order(order);
        if changed {
            self.reshow();
        }
        changed
    }
}
