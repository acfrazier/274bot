//! Interned requirement arrays shared by all compact rows.

use api_read::selected::QuestGate;

use crate::transport::StateTerm;

use super::row_index::unpack_run;

/// Start/length runs of each requirement array, the wilderness cap and flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C)]
pub struct ReqSet {
    pub(crate) runs: [u32; REQ_RUN_COUNT],
    pub(crate) wildy_cap: Option<i32>,
    pub(crate) flags: u8,
    pub(crate) _pad: [u8; 3],
}

const _: () = assert!(std::mem::size_of::<ReqSet>() <= 64);

pub(crate) const REQ_RUN_COUNT: usize = 12;
pub(crate) const RUN_SKILL: usize = 0;
pub(crate) const RUN_ITEM: usize = 1;
pub(crate) const RUN_CONSUMED: usize = 2;
pub(crate) const RUN_RETURNS: usize = 3;
pub(crate) const RUN_VARP: usize = 4;
pub(crate) const RUN_QUEST: usize = 5;
pub(crate) const RUN_WORN: usize = 6;
pub(crate) const RUN_WORN_ALL: usize = 7;
pub(crate) const RUN_FORBIDDEN_HELD: usize = 8;
pub(crate) const RUN_FORBIDDEN_WORN: usize = 9;
pub(crate) const RUN_CONDITIONS: usize = 10;
pub(crate) const RUN_STATE_CONDITIONS: usize = 11;
pub(crate) const MEMBERS_FLAG: u8 = 1;

impl ReqSet {
    #[inline]
    fn run(self, index: usize) -> (usize, usize) {
        unpack_run(self.runs[index])
    }

    #[inline]
    pub(crate) fn pairs(self, table: &ReqTable, index: usize) -> &[(i32, i32)] {
        let (start, len) = self.run(index);
        &table.pairs[start..start + len]
    }

    #[inline]
    pub(crate) fn ids(self, table: &ReqTable, index: usize) -> &[i32] {
        let (start, len) = self.run(index);
        &table.ids[start..start + len]
    }

    #[inline]
    pub(crate) fn names(self, table: &ReqTable) -> &[Box<str>] {
        let (start, len) = self.run(RUN_QUEST);
        &table.names[start..start + len]
    }

    #[inline]
    pub(crate) fn conditions(self, table: &ReqTable) -> &[QuestGate] {
        let (start, len) = self.run(RUN_CONDITIONS);
        &table.conditions[start..start + len]
    }

    #[inline]
    pub(crate) fn state_conditions(self, table: &ReqTable) -> &[StateTerm] {
        let (start, len) = self.run(RUN_STATE_CONDITIONS);
        &table.state_conditions[start..start + len]
    }

    #[inline]
    pub(crate) fn members(self) -> bool {
        self.flags & MEMBERS_FLAG != 0
    }
}

/// Interned requirement arrays shared by all rows.
#[derive(Debug, Default)]
pub struct ReqTable {
    pub(crate) pairs: Box<[(i32, i32)]>,
    pub(crate) ids: Box<[i32]>,
    pub(crate) names: Box<[Box<str>]>,
    pub(crate) conditions: Box<[QuestGate]>,
    pub(crate) state_conditions: Box<[StateTerm]>,
    pub(crate) sets: Box<[ReqSet]>,
}
