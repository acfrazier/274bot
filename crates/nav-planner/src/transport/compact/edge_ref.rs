//! Borrowed compact rows and their owned-edge reconstruction.

use crate::quest_gates::QuestGates;
use crate::transport::{EdgeExtra, TransportEdge};

use super::edge_body::EdgeBody;
use super::edge_state::RowState;
use super::req_table::{
    ReqSet, ReqTable, RUN_CONSUMED, RUN_FORBIDDEN_HELD, RUN_FORBIDDEN_WORN, RUN_ITEM, RUN_RETURNS,
    RUN_SKILL, RUN_VARP, RUN_WORN, RUN_WORN_ALL,
};

/// A borrowed transport row: body facts, requirement set and packed index.
#[derive(Clone, Copy)]
pub struct EdgeRef<'a> {
    pub(crate) body: &'a EdgeBody,
    pub(crate) reqs: &'a ReqTable,
    pub(crate) set: &'a ReqSet,
    pub(crate) row: u32,
    pub(crate) state: Option<&'a RowState>,
}

impl<'a> EdgeRef<'a> {
    pub(crate) fn extra_debug(self) -> Option<&'a dyn std::fmt::Debug> {
        self.state.map(|extra| extra as &dyn std::fmt::Debug)
    }

    /// Row index in its graph array (ordinary or teleport).
    pub const fn row(self) -> u32 {
        self.row
    }

    /// Clone the owned edge behind this borrowed row.
    pub fn to_owned(self) -> TransportEdge {
        TransportEdge {
            kind: self.body.kind,
            at: self.body.at,
            to: self.body.to,
            takeoff: self.body.takeoff(),
            player_delta: self.body.player_delta(),
            loc_id: self.body.loc_id,
            option: self.body.option,
            ticks: self.body.ticks,
            dir: self.body.dir(),
            open_loc_id: self.body.open_loc_id(),
            skill_req: self.owned_pairs(RUN_SKILL),
            item_req: self.owned_pairs(RUN_ITEM),
            consumed_req: self.owned_pairs(RUN_CONSUMED),
            item_returns: self.owned_pairs(RUN_RETURNS),
            quest_req: self.owned_quest_names(),
            varp_req: self.owned_pairs(RUN_VARP),
            worn_req: self.owned_ids(RUN_WORN),
            worn_all_req: self.owned_ids(RUN_WORN_ALL),
            forbidden_held: self.owned_ids(RUN_FORBIDDEN_HELD),
            forbidden_worn: self.owned_ids(RUN_FORBIDDEN_WORN),
            members_req: self.set.members(),
            wildy_cap: self.set.wildy_cap,
            quest_gates: self.owned_quest_gates(),
            extra: self.owned_extra(),
        }
    }

    fn owned_pairs(self, run: usize) -> Vec<(i32, i32)> {
        self.set.pairs(self.reqs, run).to_vec()
    }

    fn owned_ids(self, run: usize) -> Vec<i32> {
        self.set.ids(self.reqs, run).to_vec()
    }

    fn owned_quest_names(self) -> Vec<String> {
        self.set
            .names(self.reqs)
            .iter()
            .map(|name| name.to_string())
            .collect()
    }

    fn owned_quest_gates(self) -> Option<QuestGates> {
        let gates = self.set.conditions(self.reqs);
        (!gates.is_empty()).then(|| {
            QuestGates::new(gates.iter().cloned())
                .expect("compact graph stores canonical non-empty gates")
        })
    }

    fn owned_extra(self) -> Option<Box<EdgeExtra>> {
        self.state.map(|extra| {
            Box::new(EdgeExtra {
                conditions: extra.conditions.to_vec(),
                walk_through: extra.walk_through,
                sequence: extra.sequence,
            })
        })
    }
}
