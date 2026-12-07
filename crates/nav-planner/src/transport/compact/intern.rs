//! Requirement-set interning: deduplicate owned edges into shared sets.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};

use api_read::selected::QuestGate;

use crate::quest_gates::QuestGates;
use crate::transport::TransportEdge;

use super::req_table::{
    ReqSet, ReqTable, REQ_RUN_COUNT, RUN_CONDITIONS, RUN_CONSUMED, RUN_FORBIDDEN_HELD,
    RUN_FORBIDDEN_WORN, RUN_ITEM, RUN_QUEST, RUN_RETURNS, RUN_SKILL, RUN_VARP, RUN_WORN,
    RUN_WORN_ALL,
};
use super::row_index::pack_run;

#[derive(Clone, PartialEq, Eq)]
struct ReqKey {
    skill: Vec<(i32, i32)>,
    item: Vec<(i32, i32)>,
    consumed: Vec<(i32, i32)>,
    returns: Vec<(i32, i32)>,
    varp: Vec<(i32, i32)>,
    quest: Vec<Box<str>>,
    worn: Vec<i32>,
    worn_all: Vec<i32>,
    forbidden_held: Vec<i32>,
    forbidden_worn: Vec<i32>,
    members: bool,
    wildy_cap: Option<i32>,
    gates: Vec<QuestGate>,
}

impl Hash for ReqKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.skill.hash(state);
        self.item.hash(state);
        self.consumed.hash(state);
        self.returns.hash(state);
        self.varp.hash(state);
        self.quest.hash(state);
        self.worn.hash(state);
        self.worn_all.hash(state);
        self.forbidden_held.hash(state);
        self.forbidden_worn.hash(state);
        self.members.hash(state);
        self.wildy_cap.hash(state);
        for gate in &self.gates {
            hash_gate(gate, state);
        }
    }
}

fn hash_gate<H: Hasher>(gate: &QuestGate, state: &mut H) {
    match gate {
        QuestGate::Complete(quest) => {
            0u8.hash(state);
            quest.0.as_ref().hash(state);
        }
        QuestGate::Window(window) | QuestGate::WindowOrComplete(window) => {
            u8::from(matches!(gate, QuestGate::WindowOrComplete(_))).hash(state);
            window.quest.0.as_ref().hash(state);
            window.signal.0.as_ref().hash(state);
            window.values.min.hash(state);
            window.values.max.hash(state);
        }
    }
}

#[derive(Default)]
pub(crate) struct ReqTableBuilder {
    pairs: Vec<(i32, i32)>,
    ids: Vec<i32>,
    names: Vec<Box<str>>,
    conditions: Vec<QuestGate>,
    sets: Vec<ReqSet>,
    indexes: HashMap<ReqKey, u32>,
}

impl ReqTableBuilder {
    pub(crate) fn intern(&mut self, edge: &TransportEdge) -> u32 {
        let key = req_key(edge);
        if let Some(&index) = self.indexes.get(&key) {
            return index;
        }
        let runs = self.append_runs(&key);
        let set = ReqSet {
            runs,
            wildy_cap: key.wildy_cap,
            flags: u8::from(key.members),
            _pad: [0; 3],
        };
        let index = self.sets.len() as u32;
        self.sets.push(set);
        self.indexes.insert(key, index);
        index
    }

    fn append_runs(&mut self, key: &ReqKey) -> [u32; REQ_RUN_COUNT] {
        let mut runs = [0; REQ_RUN_COUNT];
        self.append_pair_runs(&mut runs, key);
        self.append_id_runs(&mut runs, key);
        runs[RUN_CONDITIONS] = pack_run(self.conditions.len(), key.gates.len());
        self.conditions.extend(key.gates.iter().cloned());
        runs
    }

    fn append_pair_runs(&mut self, runs: &mut [u32; REQ_RUN_COUNT], key: &ReqKey) {
        let pairs = [
            (RUN_SKILL, &key.skill),
            (RUN_ITEM, &key.item),
            (RUN_CONSUMED, &key.consumed),
            (RUN_RETURNS, &key.returns),
            (RUN_VARP, &key.varp),
        ];
        for (run, values) in pairs {
            runs[run] = pack_run(self.pairs.len(), values.len());
            self.pairs.extend_from_slice(values);
        }
        runs[RUN_QUEST] = pack_run(self.names.len(), key.quest.len());
        self.names.extend(key.quest.iter().cloned());
    }

    fn append_id_runs(&mut self, runs: &mut [u32; REQ_RUN_COUNT], key: &ReqKey) {
        let ids = [
            (RUN_WORN, &key.worn),
            (RUN_WORN_ALL, &key.worn_all),
            (RUN_FORBIDDEN_HELD, &key.forbidden_held),
            (RUN_FORBIDDEN_WORN, &key.forbidden_worn),
        ];
        for (run, values) in ids {
            runs[run] = pack_run(self.ids.len(), values.len());
            self.ids.extend_from_slice(values);
        }
    }

    pub(crate) fn finish(self) -> ReqTable {
        ReqTable {
            pairs: self.pairs.into_boxed_slice(),
            ids: self.ids.into_boxed_slice(),
            names: self.names.into_boxed_slice(),
            conditions: self.conditions.into_boxed_slice(),
            state_conditions: Box::new([]),
            sets: self.sets.into_boxed_slice(),
        }
    }
}

fn req_key(edge: &TransportEdge) -> ReqKey {
    let gates: Vec<QuestGate> = edge
        .quest_gates
        .as_ref()
        .map_or(&[][..], QuestGates::gates)
        .to_vec();
    ReqKey {
        skill: edge.skill_req.clone(),
        item: edge.item_req.clone(),
        consumed: edge.consumed_req.clone(),
        returns: edge.item_returns.clone(),
        varp: edge.varp_req.clone(),
        quest: edge
            .quest_req
            .iter()
            .map(|name| name.as_str().into())
            .collect(),
        worn: edge.worn_req.clone(),
        worn_all: edge.worn_all_req.clone(),
        forbidden_held: edge.forbidden_held.clone(),
        forbidden_worn: edge.forbidden_worn.clone(),
        members: edge.members_req,
        wildy_cap: edge.wildy_cap,
        gates,
    }
}
