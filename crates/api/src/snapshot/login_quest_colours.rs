use super::{QuestListStatus, QuestStatusView};

const MAX_QUEST_ROWS: usize = 256;
const WORD_BITS: usize = u64::BITS as usize;
const BITSET_WORDS: usize = MAX_QUEST_ROWS / WORD_BITS;

#[doc(hidden)]
#[derive(Debug, Default)]
pub struct LoginQuestColours {
    eligible: [u64; BITSET_WORDS],
    session: Option<u64>,
    root: i32,
    count: u16,
    armed: bool,
    initialized: bool,
}

impl LoginQuestColours {
    #[doc(hidden)]
    pub fn observe_session(
        &mut self,
        session: u64,
        cold_login: bool,
        player_info_since_login: u64,
    ) {
        if self.session != Some(session) {
            self.invalidate();
            self.session = Some(session);
            if cold_login && player_info_since_login <= 1 {
                self.begin_fresh_login();
            }
        }
        if self.needs_initial_observation() && player_info_since_login > 1 {
            self.invalidate();
        }
    }

    #[doc(hidden)]
    pub fn begin_fresh_login(&mut self) {
        self.eligible = [0; BITSET_WORDS];
        self.root = 0;
        self.count = 0;
        self.armed = true;
        self.initialized = false;
    }

    #[doc(hidden)]
    pub fn invalidate(&mut self) {
        self.eligible = [0; BITSET_WORDS];
        self.root = 0;
        self.count = 0;
        self.armed = false;
        self.initialized = false;
    }

    #[doc(hidden)]
    pub const fn needs_initial_observation(&self) -> bool {
        self.armed && !self.initialized
    }

    #[doc(hidden)]
    pub fn observe(&mut self, root: i32, rows: &[QuestStatusView], stable: bool) {
        if !self.armed {
            return;
        }
        if rows.len() > MAX_QUEST_ROWS {
            self.invalidate();
            return;
        }
        if self.initialized && (root != self.root || rows.len() != self.count as usize) {
            self.invalidate();
            return;
        }
        if !stable {
            return;
        }
        self.observe_stable(root, rows);
    }

    fn observe_stable(&mut self, root: i32, rows: &[QuestStatusView]) {
        if !self.initialized {
            self.root = root;
            self.count = rows.len() as u16;
            self.initialized = true;
            for (index, row) in rows.iter().enumerate() {
                if row.status() == QuestListStatus::Complete {
                    self.set_eligible(index);
                }
            }
            return;
        }
        for (index, row) in rows.iter().enumerate() {
            if row.status() != QuestListStatus::Complete {
                self.clear_eligible(index);
            }
        }
    }

    pub(super) fn eligible(&self, index: usize) -> bool {
        self.armed
            && self.initialized
            && index < self.count as usize
            && self.eligible[index / WORD_BITS] & (1 << (index % WORD_BITS)) != 0
    }

    fn set_eligible(&mut self, index: usize) {
        self.eligible[index / WORD_BITS] |= 1 << (index % WORD_BITS);
    }

    fn clear_eligible(&mut self, index: usize) {
        self.eligible[index / WORD_BITS] &= !(1 << (index % WORD_BITS));
    }
}
