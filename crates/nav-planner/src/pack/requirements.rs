//! Parsed REQS section: term words, requirement sets, and the shared flat
//! requirement table the compact transport graph carries.

use std::sync::Arc;

use api_read::selected::{FactKey, InclusiveRange, QuestGate, StageWindow};

use crate::quest_gates::QuestGates;
use crate::transport::{
    pack_run, ReqSet, ReqTable, StateTerm, StateVar, StateVarId, MAX_RUN_LEN, MAX_RUN_START,
    MEMBERS_FLAG, REQ_RUN_COUNT, RUN_CONDITIONS, RUN_CONSUMED, RUN_FORBIDDEN_HELD,
    RUN_FORBIDDEN_WORN, RUN_ITEM, RUN_QUEST, RUN_RETURNS, RUN_SKILL, RUN_STATE_CONDITIONS,
    RUN_VARP, RUN_WORN, RUN_WORN_ALL,
};

use super::term_kinds::TermKind;
use super::{PackError, SequenceFault};

#[derive(Debug, Clone)]
pub(super) enum Word {
    Integer(i32),
    String(Arc<str>),
}

impl Word {
    pub(super) fn integer(&self) -> i32 {
        match self {
            Self::Integer(value) => *value,
            Self::String(_) => unreachable!("validated term word type"),
        }
    }

    pub(super) fn string(&self) -> &Arc<str> {
        match self {
            Self::String(value) => value,
            Self::Integer(_) => unreachable!("validated term word type"),
        }
    }
}

#[derive(Debug)]
pub(super) struct Term {
    pub(super) kind: TermKind,
    pub(super) words: Vec<Word>,
    pub(super) list: Vec<i32>,
}

#[derive(Debug)]
pub(super) struct TermRun {
    pub(super) first: usize,
    pub(super) end: usize,
}

/// Parsed REQS section, retained until EDGE rows have been read.
pub(super) struct Requirements {
    terms: Vec<Term>,
    sets: Vec<TermRun>,
}

impl Requirements {
    pub(super) fn new(terms: Vec<Term>, sets: Vec<TermRun>) -> Self {
        Self { terms, sets }
    }

    /// Convert the parsed sets into the shared flat requirement table. Set
    /// indexes stay exactly as the REQS section declared them.
    pub(super) fn into_compact(self, vars: &[Arc<StateVar>]) -> Result<ReqTable, PackError> {
        let mut shared = SharedTables::default();
        let mut collector = SetCollector::default();
        let mut sets = Vec::with_capacity(self.sets.len());
        for run in &self.sets {
            collector.clear();
            let parts = collector.collect(&self.terms[run.first..run.end], vars)?;
            sets.push(finish_set(&mut shared, &mut collector, parts)?);
        }
        Ok(shared.into_table(sets))
    }
}

/// The shared flat arrays every requirement set appends into.
#[derive(Default)]
struct SharedTables {
    pairs: Vec<(i32, i32)>,
    ids: Vec<i32>,
    names: Vec<Box<str>>,
    conditions: Vec<QuestGate>,
    state_conditions: Vec<StateTerm>,
}

impl SharedTables {
    fn into_table(self, sets: Vec<ReqSet>) -> ReqTable {
        ReqTable {
            pairs: self.pairs.into_boxed_slice(),
            ids: self.ids.into_boxed_slice(),
            names: self.names.into_boxed_slice(),
            conditions: self.conditions.into_boxed_slice(),
            state_conditions: self.state_conditions.into_boxed_slice(),
            sets: sets.into_boxed_slice(),
        }
    }
}

/// Scratch collectors for one requirement set while its terms are classified.
#[derive(Default)]
struct SetCollector {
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
    quest_gates: Vec<QuestGate>,
    state_terms: Vec<StateTerm>,
    has_worn_any: bool,
    members: bool,
    wildy_cap: Option<i32>,
    has_returns: bool,
    has_consumed: bool,
}

/// The collected arrays of one requirement set, ready for the shared tables.
struct SetParts {
    runs: [u32; REQ_RUN_COUNT],
    wildy_cap: Option<i32>,
    members: bool,
}

impl SetCollector {
    fn clear(&mut self) {
        self.skill.clear();
        self.item.clear();
        self.consumed.clear();
        self.returns.clear();
        self.varp.clear();
        self.quest.clear();
        self.worn.clear();
        self.worn_all.clear();
        self.forbidden_held.clear();
        self.forbidden_worn.clear();
        self.quest_gates.clear();
        self.state_terms.clear();
        self.has_worn_any = false;
        self.members = false;
        self.wildy_cap = None;
        self.has_returns = false;
        self.has_consumed = false;
    }

    fn collect(&mut self, terms: &[Term], vars: &[Arc<StateVar>]) -> Result<SetParts, PackError> {
        for term in terms {
            self.collect_term(term, vars)?;
        }
        if self.has_returns && !self.has_consumed {
            return Err(PackError::BadLength(
                "item_returns require a consumed_req".into(),
            ));
        }
        Ok(SetParts {
            runs: [0; REQ_RUN_COUNT],
            wildy_cap: self.wildy_cap,
            members: self.members,
        })
    }

    fn collect_term(&mut self, term: &Term, vars: &[Arc<StateVar>]) -> Result<(), PackError> {
        match term.kind {
            TermKind::SkillMin
            | TermKind::HeldMin
            | TermKind::Consumes
            | TermKind::Returns
            | TermKind::VarpMin
            | TermKind::WildyMax => self.collect_numeric(term),
            TermKind::WornAny | TermKind::WornAll | TermKind::AbsentHeld | TermKind::AbsentWorn => {
                self.collect_list(term)
            }
            TermKind::JournalComplete
            | TermKind::QuestComplete
            | TermKind::QuestWindow
            | TermKind::QuestWindowOrComplete => self.collect_gate(term),
            TermKind::Members => {
                self.members = true;
                Ok(())
            }
            TermKind::StateIs => self.collect_state_is(term, vars),
        }
    }

    fn collect_numeric(&mut self, term: &Term) -> Result<(), PackError> {
        match term.kind {
            TermKind::SkillMin => self.skill.push(pair(term)),
            TermKind::HeldMin => self.collect_item(term)?,
            TermKind::Consumes => self.collect_consumed(term)?,
            TermKind::Returns => self.collect_returns(term)?,
            TermKind::VarpMin => self.varp.push(pair(term)),
            TermKind::WildyMax => self.collect_wildy_max(term),
            _ => unreachable!("collect_term routes only numeric kinds here"),
        }
        Ok(())
    }

    fn collect_list(&mut self, term: &Term) -> Result<(), PackError> {
        match term.kind {
            TermKind::WornAny => self.collect_worn_any(term)?,
            TermKind::WornAll => self.worn_all.extend_from_slice(&term.list),
            TermKind::AbsentHeld => self.forbidden_held.extend_from_slice(&term.list),
            TermKind::AbsentWorn => self.forbidden_worn.extend_from_slice(&term.list),
            _ => unreachable!("collect_term routes only list kinds here"),
        }
        Ok(())
    }

    fn collect_gate(&mut self, term: &Term) -> Result<(), PackError> {
        match term.kind {
            TermKind::JournalComplete => self.quest.push(term.words[0].string().as_ref().into()),
            TermKind::QuestComplete => self.collect_quest_complete(term),
            TermKind::QuestWindow | TermKind::QuestWindowOrComplete => {
                self.collect_quest_window(term)
            }
            _ => unreachable!("collect_term routes only quest-gate kinds here"),
        }
        Ok(())
    }

    fn collect_item(&mut self, term: &Term) -> Result<(), PackError> {
        let value = pair(term);
        if value.1 <= 0 {
            return Err(non_positive("item_req"));
        }
        self.item.push(value);
        Ok(())
    }

    fn collect_consumed(&mut self, term: &Term) -> Result<(), PackError> {
        let value = pair(term);
        if value.1 <= 0 {
            return Err(non_positive("consumed_req"));
        }
        self.has_consumed = true;
        self.consumed.push(value);
        Ok(())
    }

    fn collect_returns(&mut self, term: &Term) -> Result<(), PackError> {
        let value = pair(term);
        if value.1 <= 0 {
            return Err(non_positive("item_returns"));
        }
        self.has_returns = true;
        self.returns.push(value);
        Ok(())
    }

    fn collect_worn_any(&mut self, term: &Term) -> Result<(), PackError> {
        if self.has_worn_any {
            return Err(PackError::BadLength(
                "multiple worn_any terms cannot be represented by one edge field".into(),
            ));
        }
        self.has_worn_any = true;
        self.worn.extend_from_slice(&term.list);
        Ok(())
    }

    fn collect_wildy_max(&mut self, term: &Term) {
        let cap = term.words[0].integer();
        self.wildy_cap = Some(self.wildy_cap.map_or(cap, |old: i32| old.min(cap)));
    }

    fn collect_quest_complete(&mut self, term: &Term) {
        self.quest_gates
            .push(QuestGate::Complete(FactKey(Arc::clone(
                term.words[0].string(),
            ))));
    }

    fn collect_quest_window(&mut self, term: &Term) {
        let window = stage_window(term);
        self.quest_gates
            .push(if term.kind == TermKind::QuestWindow {
                QuestGate::Window(window)
            } else {
                QuestGate::WindowOrComplete(window)
            });
    }

    fn collect_state_is(&mut self, term: &Term, vars: &[Arc<StateVar>]) -> Result<(), PackError> {
        let var =
            u16::try_from(term.words[0].integer()).map_err(|_| PackError::SequenceInvalid {
                fault: SequenceFault::StateVariable,
            })?;
        let want =
            u8::try_from(term.words[1].integer()).map_err(|_| PackError::SequenceInvalid {
                fault: SequenceFault::StateValue,
            })?;
        let spec = vars.get(var as usize).ok_or(PackError::SequenceInvalid {
            fault: SequenceFault::StateVariable,
        })?;
        if usize::from(want) >= spec.values.len() {
            return Err(PackError::SequenceInvalid {
                fault: SequenceFault::StateValue,
            });
        }
        self.state_terms.push(StateTerm {
            var: StateVarId(var),
            want,
            spec: Arc::clone(spec),
        });
        Ok(())
    }
}

fn pair(term: &Term) -> (i32, i32) {
    (term.words[0].integer(), term.words[1].integer())
}

fn finish_set(
    shared: &mut SharedTables,
    collector: &mut SetCollector,
    parts: SetParts,
) -> Result<ReqSet, PackError> {
    let SetParts {
        mut runs,
        wildy_cap,
        members,
    } = parts;
    append_collected_runs(shared, collector, &mut runs)?;
    Ok(ReqSet {
        runs,
        wildy_cap,
        flags: if members { MEMBERS_FLAG } else { 0 },
        _pad: [0; 3],
    })
}

fn append_collected_runs(
    shared: &mut SharedTables,
    collector: &mut SetCollector,
    runs: &mut [u32; REQ_RUN_COUNT],
) -> Result<(), PackError> {
    if !collector.skill.is_empty() {
        runs[RUN_SKILL] = append_pairs(&mut shared.pairs, &collector.skill)?;
    }
    if !collector.item.is_empty() {
        runs[RUN_ITEM] = append_pairs(&mut shared.pairs, &collector.item)?;
    }
    if !collector.consumed.is_empty() {
        runs[RUN_CONSUMED] = append_pairs(&mut shared.pairs, &collector.consumed)?;
    }
    if !collector.returns.is_empty() {
        runs[RUN_RETURNS] = append_pairs(&mut shared.pairs, &collector.returns)?;
    }
    if !collector.varp.is_empty() {
        runs[RUN_VARP] = append_pairs(&mut shared.pairs, &collector.varp)?;
    }
    if !collector.quest.is_empty() {
        runs[RUN_QUEST] = append_names(&mut shared.names, &collector.quest)?;
    }
    append_id_runs(shared, collector, runs)?;
    append_condition_runs(shared, collector, runs)?;
    Ok(())
}

fn append_id_runs(
    shared: &mut SharedTables,
    collector: &SetCollector,
    runs: &mut [u32; REQ_RUN_COUNT],
) -> Result<(), PackError> {
    if !collector.worn.is_empty() {
        runs[RUN_WORN] = append_ids(&mut shared.ids, &collector.worn)?;
    }
    if !collector.worn_all.is_empty() {
        runs[RUN_WORN_ALL] = append_ids(&mut shared.ids, &collector.worn_all)?;
    }
    if !collector.forbidden_held.is_empty() {
        runs[RUN_FORBIDDEN_HELD] = append_ids(&mut shared.ids, &collector.forbidden_held)?;
    }
    if !collector.forbidden_worn.is_empty() {
        runs[RUN_FORBIDDEN_WORN] = append_ids(&mut shared.ids, &collector.forbidden_worn)?;
    }
    Ok(())
}

fn append_condition_runs(
    shared: &mut SharedTables,
    collector: &mut SetCollector,
    runs: &mut [u32; REQ_RUN_COUNT],
) -> Result<(), PackError> {
    let gates_owner;
    let gates = if collector.quest_gates.is_empty() {
        &[][..]
    } else {
        gates_owner = QuestGates::new(collector.quest_gates.drain(..))
            .map_err(|error| PackError::BadLength(error.to_string()))?;
        gates_owner.gates()
    };
    runs[RUN_CONDITIONS] = append_conditions(&mut shared.conditions, gates)?;
    if !collector.state_terms.is_empty() {
        runs[RUN_STATE_CONDITIONS] =
            checked_run(shared.state_conditions.len(), collector.state_terms.len())?;
        shared.state_conditions.append(&mut collector.state_terms);
    }
    Ok(())
}

fn non_positive(field: &str) -> PackError {
    PackError::BadLength(format!("{field} counts must be positive"))
}

fn checked_run(start: usize, len: usize) -> Result<u32, PackError> {
    if start > MAX_RUN_START || len > MAX_RUN_LEN {
        return Err(PackError::BadLength(format!(
            "requirement run exceeds packed bounds: start={start} len={len} max_start={MAX_RUN_START} max_len={MAX_RUN_LEN}"
        )));
    }
    Ok(pack_run(start, len))
}

fn append_pairs(pairs: &mut Vec<(i32, i32)>, values: &[(i32, i32)]) -> Result<u32, PackError> {
    let run = checked_run(pairs.len(), values.len())?;
    pairs.extend_from_slice(values);
    Ok(run)
}

fn append_ids(ids: &mut Vec<i32>, values: &[i32]) -> Result<u32, PackError> {
    let run = checked_run(ids.len(), values.len())?;
    ids.extend_from_slice(values);
    Ok(run)
}

fn append_names(names: &mut Vec<Box<str>>, values: &[Box<str>]) -> Result<u32, PackError> {
    let run = checked_run(names.len(), values.len())?;
    names.extend_from_slice(values);
    Ok(run)
}

fn append_conditions(
    conditions: &mut Vec<QuestGate>,
    values: &[QuestGate],
) -> Result<u32, PackError> {
    let run = checked_run(conditions.len(), values.len())?;
    conditions.extend_from_slice(values);
    Ok(run)
}

fn stage_window(term: &Term) -> StageWindow {
    let flags = term.words[2].integer();
    let min = (flags & 1 != 0).then_some(term.words[3].integer());
    let max = (flags & 2 != 0).then_some(term.words[4].integer());
    StageWindow {
        quest: FactKey(Arc::clone(term.words[0].string())),
        signal: FactKey(Arc::clone(term.words[1].string())),
        values: InclusiveRange { min, max },
    }
}
