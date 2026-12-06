//! Admission budget for one prerequisite owner: reissues, talks, probes and rows.
const MAX_DISTINCT_ROWS: u8 = 3;

#[derive(Default)]
pub struct PrereqBudget {
    pub(super) talks: u8,
    pub(super) probes: u8,
    pub re_issues: u8,
    journal_refresh_used: bool,
    visited: [u16; MAX_DISTINCT_ROWS as usize],
    /// One bit per visited-row index in the current session.
    visited_in_session: u8,
    visited_len: u8,
}
impl PrereqBudget {
    // The logical reissue cap is global; session revalidation spends it too.
    pub const MAX_RE_ISSUES: u8 = MAX_DISTINCT_ROWS;
    pub(in crate::quester::prereq) fn journal_refresh(&mut self) -> bool {
        if self.journal_refresh_used || self.re_issues >= Self::MAX_RE_ISSUES {
            return false;
        }
        self.journal_refresh_used = true;
        self.re_issues += 1;
        true
    }

    /// Clear only session-local admission, preserving the distinct-row roster.
    pub(in crate::quester::prereq) fn session_changed(&mut self) {
        self.visited_in_session = 0;
    }

    /// Keep one distinct-row slot across sessions and reject same-session repeats.
    pub(super) fn row(&mut self, row: u16) -> bool {
        let index = match self.visited[..usize::from(self.visited_len)]
            .iter()
            .position(|&visited| visited == row)
        {
            Some(index) if self.visited_in_session & (1_u8 << index) != 0 => return false,
            Some(index) => index,
            None => {
                if self.visited_len >= MAX_DISTINCT_ROWS {
                    return false;
                }
                let index = usize::from(self.visited_len);
                self.visited[index] = row;
                self.visited_len += 1;
                index
            }
        };
        self.visited_in_session |= 1_u8 << index;
        true
    }
}
