//! Admission budget for one prerequisite owner: reissues, talks and probes.

#[derive(Default)]
pub struct PrereqBudget {
    pub(super) talks: u8,
    pub(super) probes: u8,
    pub re_issues: u8,
}
impl PrereqBudget {
    /// Walk re-issues (prerequisite re-walks and journal refreshes) one owner
    /// may spend. A gate the walk meets again after a step is a normal return
    /// trip, not a loop; this bound is what ends a prerequisite that never
    /// proves its gate.
    pub const MAX_RE_ISSUES: u8 = 8;

    /// One bounded journal refresh, spent from the re-issue budget.
    pub(in crate::quester::prereq) fn journal_refresh(&mut self) -> bool {
        if self.re_issues >= Self::MAX_RE_ISSUES {
            return false;
        }
        self.re_issues += 1;
        true
    }
}
