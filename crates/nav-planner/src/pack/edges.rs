//! V21 transport requirement and edge sections.

use std::collections::HashSet;
use std::sync::Arc;

use crate::collision::WorldCollision;
use crate::quest_gates::QuestGates;
use crate::transport::EdgeFacts;
use crate::transport::{
    pack_approach, pack_run, Condition, DoorDir, EdgeBody as CompactEdgeBody,
    EdgeRow as CompactEdgeRow, ReqSet, ReqTable, StateTerm, StateVar, StateVarId, TransportGraph,
    TransportKind, MAX_RUN_LEN, MAX_RUN_START, MEMBERS_FLAG, NO_OPEN_LOC, PLAYER_RELATIVE,
    REQ_RUN_COUNT, RUN_CONDITIONS, RUN_CONSUMED, RUN_FORBIDDEN_HELD, RUN_FORBIDDEN_WORN, RUN_ITEM,
    RUN_QUEST, RUN_RETURNS, RUN_SKILL, RUN_STATE_CONDITIONS, RUN_VARP, RUN_WORN, RUN_WORN_ALL,
    TAKEOFF_PRESENT,
};
use api::query::loc_approach::LocApproach;
use api::selected::{FactKey, FactStrings, InclusiveRange, QuestGate, StageWindow};
use api::snapshot::WorldTile;

use super::{kind_from_u8, read_i32, read_u16, read_u32, read_u8, PackError, PackRead};

const INTEGER_WORD: u8 = 0;
const STRING_WORD: u8 = 1;
const NO_LIST: u8 = 0;
const INTEGER_LIST: u8 = 1;
const MAX_TERM_WORDS: usize = 8;
/// V21 reserves six words for an EDGE attribute, including a future stand window.
pub const MAX_EDGE_ATTRIBUTE_WORDS: u8 = 6;

const NO_WORDS: &[u8] = &[];
const ONE_INTEGER: &[u8] = &[INTEGER_WORD];
const TWO_INTEGERS: &[u8] = &[INTEGER_WORD, INTEGER_WORD];
const ONE_STRING: &[u8] = &[STRING_WORD];
const QUEST_WINDOW_WORDS: &[u8] = &[
    STRING_WORD,
    STRING_WORD,
    INTEGER_WORD,
    INTEGER_WORD,
    INTEGER_WORD,
];

/// Requirement kinds understood by this reader. Names are the wire identity;
/// numeric values only identify kinds inside one REQS section.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TermKind {
    SkillMin,
    HeldMin,
    Consumes,
    Returns,
    JournalComplete,
    VarpMin,
    WornAny,
    WornAll,
    AbsentHeld,
    AbsentWorn,
    Members,
    WildyMax,
    QuestComplete,
    QuestWindow,
    QuestWindowOrComplete,
    StateIs,
}

impl TermKind {
    /// The canonical kind-table order written by nav-bake.
    pub const ALL: [Self; 16] = [
        Self::SkillMin,
        Self::HeldMin,
        Self::Consumes,
        Self::Returns,
        Self::JournalComplete,
        Self::VarpMin,
        Self::WornAny,
        Self::WornAll,
        Self::AbsentHeld,
        Self::AbsentWorn,
        Self::Members,
        Self::WildyMax,
        Self::QuestComplete,
        Self::QuestWindow,
        Self::QuestWindowOrComplete,
        Self::StateIs,
    ];

    /// Canonical wire name.
    pub const fn name(self) -> &'static str {
        match self {
            Self::SkillMin => "skill_min",
            Self::HeldMin => "held_min",
            Self::Consumes => "consumes",
            Self::Returns => "returns",
            Self::JournalComplete => "journal_complete",
            Self::VarpMin => "varp_min",
            Self::WornAny => "worn_any",
            Self::WornAll => "worn_all",
            Self::AbsentHeld => "absent_held",
            Self::AbsentWorn => "absent_worn",
            Self::Members => "members",
            Self::WildyMax => "wildy_max",
            Self::QuestComplete => "quest_complete",
            Self::QuestWindow => "quest_window",
            Self::QuestWindowOrComplete => "quest_window_or_complete",
            Self::StateIs => "state_is",
        }
    }

    /// The word types in the REQS kind declaration (`0` integer, `1` string).
    pub const fn word_types(self) -> &'static [u8] {
        match self {
            Self::SkillMin | Self::HeldMin | Self::Consumes | Self::Returns | Self::VarpMin => {
                TWO_INTEGERS
            }
            Self::JournalComplete | Self::QuestComplete => ONE_STRING,
            Self::WornAny | Self::WornAll | Self::AbsentHeld | Self::AbsentWorn | Self::Members => {
                NO_WORDS
            }
            Self::WildyMax => ONE_INTEGER,
            Self::QuestWindow | Self::QuestWindowOrComplete => QUEST_WINDOW_WORDS,
            Self::StateIs => TWO_INTEGERS,
        }
    }

    /// The list type in the REQS kind declaration (`0` none, `1` i32 list).
    pub const fn list_type(self) -> u8 {
        match self {
            Self::WornAny | Self::WornAll | Self::AbsentHeld | Self::AbsentWorn => INTEGER_LIST,
            _ => NO_LIST,
        }
    }

    fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.name() == name)
    }
}

/// Edge-body attributes understood by this reader.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum EdgeAttribute {
    Takeoff,
    PlayerRelative,
    Dir,
    OpenLoc,
    Approach,
    WalkThrough,
    Sequence,
}

impl EdgeAttribute {
    /// The canonical attribute-table order written by nav-bake.
    pub const ALL: [Self; 7] = [
        Self::Takeoff,
        Self::PlayerRelative,
        Self::Dir,
        Self::OpenLoc,
        Self::Approach,
        Self::WalkThrough,
        Self::Sequence,
    ];

    /// Canonical wire name.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Takeoff => "takeoff",
            Self::PlayerRelative => "player_relative",
            Self::Dir => "dir",
            Self::OpenLoc => "open_loc",
            Self::Approach => "approach",
            Self::WalkThrough => "walk_through",
            Self::Sequence => "sequence",
        }
    }

    /// Word width in the EDGE attribute declaration.
    pub const fn words(self) -> u8 {
        match self {
            Self::Takeoff | Self::Approach => 3,
            Self::PlayerRelative | Self::WalkThrough => 0,
            Self::Dir | Self::OpenLoc | Self::Sequence => 1,
        }
    }

    fn from_name(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|attribute| attribute.name() == name)
    }
}

#[derive(Debug, Clone)]
enum Word {
    Integer(i32),
    String(Arc<str>),
}

impl Word {
    fn integer(&self) -> i32 {
        match self {
            Self::Integer(value) => *value,
            Self::String(_) => unreachable!("validated term word type"),
        }
    }

    fn string(&self) -> &Arc<str> {
        match self {
            Self::String(value) => value,
            Self::Integer(_) => unreachable!("validated term word type"),
        }
    }
}

#[derive(Debug)]
struct Term {
    kind: TermKind,
    words: Vec<Word>,
    list: Vec<i32>,
}

#[derive(Debug)]
struct TermRun {
    first: usize,
    end: usize,
}

/// Parsed REQS section, retained until EDGE rows have been read.
pub(super) struct Requirements {
    terms: Vec<Term>,
    sets: Vec<TermRun>,
}

impl Requirements {
    /// Convert the parsed sets into the shared flat requirement table. Set
    /// indexes stay exactly as the REQS section declared them.
    fn into_compact(self, vars: &[Arc<StateVar>]) -> Result<ReqTable, PackError> {
        let mut pairs = Vec::new();
        let mut ids = Vec::new();
        let mut names = Vec::new();
        let mut conditions = Vec::new();
        let mut state_conditions = Vec::new();
        let mut sets = Vec::with_capacity(self.sets.len());
        let mut skill = Vec::new();
        let mut item = Vec::new();
        let mut consumed = Vec::new();
        let mut returns = Vec::new();
        let mut varp = Vec::new();
        let mut quest = Vec::new();
        let mut worn = Vec::new();
        let mut worn_all = Vec::new();
        let mut forbidden_held = Vec::new();
        let mut forbidden_worn = Vec::new();
        let mut quest_gates = Vec::new();
        let mut state_terms = Vec::new();
        for run in &self.sets {
            skill.clear();
            item.clear();
            consumed.clear();
            returns.clear();
            varp.clear();
            quest.clear();
            worn.clear();
            worn_all.clear();
            forbidden_held.clear();
            forbidden_worn.clear();
            quest_gates.clear();
            state_terms.clear();
            let mut runs = [0; REQ_RUN_COUNT];
            let mut has_worn_any = false;
            let mut members = false;
            let mut wildy_cap = None;
            let mut has_returns = false;
            let mut has_consumed = false;
            for term in &self.terms[run.first..run.end] {
                match term.kind {
                    TermKind::SkillMin => {
                        skill.push((term.words[0].integer(), term.words[1].integer()));
                    }
                    TermKind::HeldMin => {
                        let pair = (term.words[0].integer(), term.words[1].integer());
                        if pair.1 <= 0 {
                            return Err(non_positive("item_req"));
                        }
                        item.push(pair);
                    }
                    TermKind::Consumes => {
                        let pair = (term.words[0].integer(), term.words[1].integer());
                        if pair.1 <= 0 {
                            return Err(non_positive("consumed_req"));
                        }
                        has_consumed = true;
                        consumed.push(pair);
                    }
                    TermKind::Returns => {
                        let pair = (term.words[0].integer(), term.words[1].integer());
                        if pair.1 <= 0 {
                            return Err(non_positive("item_returns"));
                        }
                        has_returns = true;
                        returns.push(pair);
                    }
                    TermKind::JournalComplete => {
                        quest.push(term.words[0].string().as_ref().into());
                    }
                    TermKind::VarpMin => {
                        varp.push((term.words[0].integer(), term.words[1].integer()));
                    }
                    TermKind::WornAny => {
                        if has_worn_any {
                            return Err(PackError::BadLength(
                                "multiple worn_any terms cannot be represented by one edge field"
                                    .into(),
                            ));
                        }
                        has_worn_any = true;
                        worn.extend_from_slice(&term.list);
                    }
                    TermKind::WornAll => worn_all.extend_from_slice(&term.list),
                    TermKind::AbsentHeld => forbidden_held.extend_from_slice(&term.list),
                    TermKind::AbsentWorn => forbidden_worn.extend_from_slice(&term.list),
                    TermKind::Members => members = true,
                    TermKind::WildyMax => {
                        let cap = term.words[0].integer();
                        wildy_cap = Some(wildy_cap.map_or(cap, |old: i32| old.min(cap)));
                    }
                    TermKind::QuestComplete => quest_gates.push(QuestGate::Complete(FactKey(
                        Arc::clone(term.words[0].string()),
                    ))),
                    TermKind::QuestWindow | TermKind::QuestWindowOrComplete => {
                        let window = stage_window(term);
                        quest_gates.push(if term.kind == TermKind::QuestWindow {
                            QuestGate::Window(window)
                        } else {
                            QuestGate::WindowOrComplete(window)
                        });
                    }
                    TermKind::StateIs => {
                        let var = u16::try_from(term.words[0].integer()).map_err(|_| {
                            PackError::SequenceInvalid {
                                fault: super::SequenceFault::StateVariable,
                            }
                        })?;
                        let want = u8::try_from(term.words[1].integer()).map_err(|_| {
                            PackError::SequenceInvalid {
                                fault: super::SequenceFault::StateValue,
                            }
                        })?;
                        let spec = vars.get(var as usize).ok_or(PackError::SequenceInvalid {
                            fault: super::SequenceFault::StateVariable,
                        })?;
                        if usize::from(want) >= spec.values.len() {
                            return Err(PackError::SequenceInvalid {
                                fault: super::SequenceFault::StateValue,
                            });
                        }
                        state_terms.push(StateTerm {
                            var: StateVarId(var),
                            want,
                            spec: Arc::clone(spec),
                        });
                    }
                }
            }
            if has_returns && !has_consumed {
                return Err(PackError::BadLength(
                    "item_returns require a consumed_req".into(),
                ));
            }
            if !skill.is_empty() {
                runs[RUN_SKILL] = append_pairs(&mut pairs, &skill)?;
            }
            if !item.is_empty() {
                runs[RUN_ITEM] = append_pairs(&mut pairs, &item)?;
            }
            if !consumed.is_empty() {
                runs[RUN_CONSUMED] = append_pairs(&mut pairs, &consumed)?;
            }
            if !returns.is_empty() {
                runs[RUN_RETURNS] = append_pairs(&mut pairs, &returns)?;
            }
            if !varp.is_empty() {
                runs[RUN_VARP] = append_pairs(&mut pairs, &varp)?;
            }
            if !quest.is_empty() {
                runs[RUN_QUEST] = append_names(&mut names, &quest)?;
            }
            if !worn.is_empty() {
                runs[RUN_WORN] = append_ids(&mut ids, &worn)?;
            }
            if !worn_all.is_empty() {
                runs[RUN_WORN_ALL] = append_ids(&mut ids, &worn_all)?;
            }
            if !forbidden_held.is_empty() {
                runs[RUN_FORBIDDEN_HELD] = append_ids(&mut ids, &forbidden_held)?;
            }
            if !forbidden_worn.is_empty() {
                runs[RUN_FORBIDDEN_WORN] = append_ids(&mut ids, &forbidden_worn)?;
            }
            let gates_owner;
            let gates = if quest_gates.is_empty() {
                &[][..]
            } else {
                gates_owner = QuestGates::new(quest_gates.drain(..))
                    .map_err(|error| PackError::BadLength(error.to_string()))?;
                gates_owner.gates()
            };
            runs[RUN_CONDITIONS] = append_conditions(&mut conditions, gates)?;
            if !state_terms.is_empty() {
                runs[RUN_STATE_CONDITIONS] =
                    checked_run(state_conditions.len(), state_terms.len())?;
                state_conditions.append(&mut state_terms);
            }
            sets.push(ReqSet {
                runs,
                wildy_cap,
                flags: if members { MEMBERS_FLAG } else { 0 },
                _pad: [0; 3],
            });
        }
        Ok(ReqTable {
            pairs: pairs.into_boxed_slice(),
            ids: ids.into_boxed_slice(),
            names: names.into_boxed_slice(),
            conditions: conditions.into_boxed_slice(),
            state_conditions: state_conditions.into_boxed_slice(),
            sets: sets.into_boxed_slice(),
        })
    }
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

/// Read a REQS section. String-word indexes are resolved here, while row-to-set
/// references remain deferred until EDGE has also been read.
pub(super) fn read_requirements<R: PackRead>(
    reader: &mut R,
    strings: &mut FactStrings,
) -> Result<Requirements, PackError> {
    let kind_count = read_u16(reader)? as usize;
    let mut kinds = Vec::with_capacity(kind_count.min(reader.remaining() / 3));
    let mut seen_kinds = HashSet::with_capacity(kind_count.min(TermKind::ALL.len()));
    for _ in 0..kind_count {
        let name = read_name(reader, "term kind")?;
        let word_count = read_u8(reader)? as usize;
        if word_count > MAX_TERM_WORDS {
            return Err(unknown_term_kind(&name));
        }
        let mut word_types = [0; MAX_TERM_WORDS];
        for word_type in &mut word_types[..word_count] {
            *word_type = read_u8(reader)?;
        }
        let list_type = read_u8(reader)?;
        let Some(kind) = TermKind::from_name(&name) else {
            return Err(unknown_term_kind(&name));
        };
        if &word_types[..word_count] != kind.word_types() || list_type != kind.list_type() {
            return Err(unknown_term_kind(&name));
        }
        if !seen_kinds.insert(kind) {
            return Err(PackError::BadLength(format!(
                "REQS repeats term kind {name}"
            )));
        }
        kinds.push(kind);
    }

    let string_count = read_u32(reader)? as usize;
    let mut string_table = Vec::with_capacity(string_count.min(reader.remaining() / 2));
    for _ in 0..string_count {
        let len = read_u16(reader)? as usize;
        if len > reader.remaining() {
            return Err(PackError::Truncated);
        }
        let mut bytes = vec![0; len];
        reader.read_bytes_exact(&mut bytes)?;
        let value = std::str::from_utf8(&bytes)
            .map_err(|_| PackError::BadLength("REQS string is not UTF-8".into()))?;
        string_table.push(Arc::from(value));
    }

    let term_count = read_u32(reader)? as usize;
    let mut terms = Vec::with_capacity(term_count.min(reader.remaining()));
    for _ in 0..term_count {
        let kind_index = read_u8(reader)? as usize;
        let kind = *kinds.get(kind_index).ok_or_else(|| {
            PackError::BadLength(format!("REQS term references missing kind {kind_index}"))
        })?;
        let mut words = Vec::with_capacity(kind.word_types().len());
        for (index, word_type) in kind.word_types().iter().copied().enumerate() {
            words.push(match word_type {
                INTEGER_WORD => Word::Integer(read_i32(reader)?),
                STRING_WORD => {
                    let string_index = read_u32(reader)?;
                    let value = string_table.get(string_index as usize).ok_or_else(|| {
                        PackError::StringIndex {
                            kind: kind.name().into(),
                            index: string_index,
                        }
                    })?;
                    let value = if matches!(
                        kind,
                        TermKind::QuestComplete
                            | TermKind::QuestWindow
                            | TermKind::QuestWindowOrComplete
                    ) {
                        strings.intern(value)
                    } else {
                        Arc::clone(value)
                    };
                    Word::String(value)
                }
                _ => return Err(unknown_term_kind(kind.name())),
            });
            debug_assert_eq!(index, words.len() - 1);
        }
        let list = if kind.list_type() == INTEGER_LIST {
            let count = read_u16(reader)? as usize;
            let byte_len = count.checked_mul(4).ok_or(PackError::Truncated)?;
            if byte_len > reader.remaining() {
                return Err(PackError::Truncated);
            }
            let mut values = Vec::with_capacity(count);
            for _ in 0..count {
                values.push(read_i32(reader)?);
            }
            values
        } else {
            Vec::new()
        };
        let term = Term { kind, words, list };
        validate_term(&term)?;
        terms.push(term);
    }

    let set_count = read_u32(reader)? as usize;
    if set_count == 0 {
        return Err(PackError::BadLength(
            "REQS must contain empty requirement set 0".into(),
        ));
    }
    let mut sets = Vec::with_capacity(set_count.min(reader.remaining() / 6));
    for index in 0..set_count {
        let first = read_u32(reader)? as usize;
        let len = read_u16(reader)? as usize;
        let end = first
            .checked_add(len)
            .ok_or_else(|| PackError::BadLength("requirement set term range overflows".into()))?;
        if end > terms.len() {
            return Err(PackError::BadLength(format!(
                "requirement set {index} exceeds the term table"
            )));
        }
        if index == 0 && (first != 0 || len != 0) {
            return Err(PackError::BadLength(
                "REQS requirement set 0 must be empty".into(),
            ));
        }
        sets.push(TermRun { first, end });
    }

    Ok(Requirements { terms, sets })
}

fn validate_term(term: &Term) -> Result<(), PackError> {
    match term.kind {
        TermKind::WildyMax if term.words[0].integer() < 0 => Err(PackError::BadLength(
            "wildy_max must be a non-negative level".into(),
        )),
        TermKind::WornAny if term.list.is_empty() => Err(PackError::BadLength(
            "worn_any must contain at least one object".into(),
        )),
        TermKind::QuestComplete if term.words[0].string().is_empty() => Err(PackError::BadLength(
            "quest_complete key must not be empty".into(),
        )),
        TermKind::QuestWindow | TermKind::QuestWindowOrComplete => {
            let quest = term.words[0].string();
            let signal = term.words[1].string();
            let flags = term.words[2].integer();
            let min_value = term.words[3].integer();
            let max_value = term.words[4].integer();
            if quest.is_empty() || signal.is_empty() {
                return Err(PackError::BadLength(
                    "quest window keys must not be empty".into(),
                ));
            }
            if flags < 0 || flags & !0x03 != 0 {
                return Err(PackError::BadLength(format!(
                    "quest window bound flags {flags} exceed 0x03"
                )));
            }
            let min = (flags & 1 != 0).then_some(min_value);
            let max = (flags & 2 != 0).then_some(max_value);
            if (min.is_none() && min_value != 0) || (max.is_none() && max_value != 0) {
                return Err(PackError::BadLength(
                    "unbounded quest window bound has a nonzero value".into(),
                ));
            }
            match (min, max) {
                (None, None) => Err(PackError::BadLength(
                    "quest window must have at least one bound".into(),
                )),
                (Some(min), Some(max)) if min > max => Err(PackError::BadLength(
                    "quest window minimum exceeds its maximum".into(),
                )),
                _ => Ok(()),
            }
        }
        _ => Ok(()),
    }
}

fn unknown_term_kind(name: &str) -> PackError {
    PackError::UnknownTermKind { name: name.into() }
}

fn read_name<R: PackRead>(reader: &mut R, what: &str) -> Result<Box<str>, PackError> {
    let len = read_u8(reader)? as usize;
    let mut bytes = vec![0; len];
    reader.read_bytes_exact(&mut bytes)?;
    String::from_utf8(bytes)
        .map(String::into_boxed_str)
        .map_err(|_| PackError::BadLength(format!("{what} name is not UTF-8")))
}

#[derive(Debug)]
struct EdgeBody {
    kind: TransportKind,
    at: WorldTile,
    to: WorldTile,
    loc_id: i32,
    option: i32,
    ticks: i32,
    takeoff: Option<WorldTile>,
    player_relative: bool,
    dir: Option<DoorDir>,
    open_loc_id: Option<i32>,
    approach: Option<LocApproach>,
    walk_through: bool,
    sequence: Option<u16>,
}

#[derive(Debug, Clone, Copy)]
struct EdgeRow {
    body: u32,
    set: u32,
}

/// Parsed EDGE bodies and row runs. Set indexes are intentionally not checked
/// until both REQS and EDGE are available.
pub(super) struct Edges {
    bodies: Vec<EdgeBody>,
    rows: Vec<EdgeRow>,
    teleport_rows: Vec<EdgeRow>,
}

/// Read an EDGE section, validating body attributes and row-to-body use.
pub(super) fn read_edges<R: PackRead>(reader: &mut R) -> Result<Edges, PackError> {
    let attr_count = read_u16(reader)? as usize;
    let mut attributes = Vec::with_capacity(attr_count.min(reader.remaining() / 3));
    let mut seen_attributes = HashSet::with_capacity(EdgeAttribute::ALL.len());
    for _ in 0..attr_count {
        let name = read_name(reader, "edge attribute")?;
        let word_count = read_u8(reader)?;
        let Some(attribute) = EdgeAttribute::from_name(&name) else {
            return Err(PackError::UnknownEdgeAttribute { name });
        };
        if word_count > MAX_EDGE_ATTRIBUTE_WORDS || word_count != attribute.words() {
            return Err(PackError::UnknownEdgeAttribute { name });
        }
        if !seen_attributes.insert(attribute) {
            return Err(PackError::BadLength(format!(
                "EDGE repeats attribute {name}"
            )));
        }
        attributes.push(attribute);
    }

    let body_count = read_u32(reader)? as usize;
    let mut bodies = Vec::with_capacity(body_count.min(reader.remaining() / 38));
    for _ in 0..body_count {
        let kind = kind_from_u8(read_u8(reader)?)?;
        let at = read_tile(reader)?;
        let to = read_tile(reader)?;
        let loc_id = read_i32(reader)?;
        let option = read_i32(reader)?;
        let ticks = read_i32(reader)?;
        let body_attr_count = read_u8(reader)? as usize;
        let mut body = EdgeBody {
            kind,
            at,
            to,
            loc_id,
            option,
            ticks,
            takeoff: None,
            player_relative: false,
            dir: None,
            open_loc_id: None,
            approach: None,
            walk_through: false,
            sequence: None,
        };
        let mut seen = 0u16;
        for _ in 0..body_attr_count {
            let attribute_index = read_u8(reader)? as usize;
            let attribute = *attributes.get(attribute_index).ok_or_else(|| {
                PackError::BadLength(format!(
                    "EDGE body references missing attribute {attribute_index}"
                ))
            })?;
            let flag = 1u16 << attribute as u8;
            if seen & flag != 0 {
                return Err(PackError::BadLength(format!(
                    "EDGE body repeats attribute {}",
                    attribute.name()
                )));
            }
            seen |= flag;
            let mut words = [0; MAX_EDGE_ATTRIBUTE_WORDS as usize];
            for word in &mut words[..attribute.words() as usize] {
                *word = read_i32(reader)?;
            }
            match attribute {
                EdgeAttribute::Takeoff => {
                    let takeoff = WorldTile {
                        x: words[0],
                        z: words[1],
                        level: words[2],
                    };
                    super::validate_takeoff(at, takeoff)?;
                    body.takeoff = Some(takeoff);
                }
                EdgeAttribute::PlayerRelative => body.player_relative = true,
                EdgeAttribute::Dir => {
                    body.dir = Some(match words[0] {
                        1 => DoorDir::N,
                        2 => DoorDir::E,
                        3 => DoorDir::S,
                        4 => DoorDir::W,
                        value => {
                            return Err(PackError::BadLength(format!(
                                "edge dir {value} is not in 1..=4"
                            )));
                        }
                    });
                }
                EdgeAttribute::OpenLoc => {
                    if words[0] == -1 {
                        return Err(PackError::BadLength(
                            "open_loc -1 is reserved for an absent value".into(),
                        ));
                    }
                    body.open_loc_id = Some(words[0]);
                }
                EdgeAttribute::Approach => {
                    let width = u8::try_from(words[0])
                        .map_err(|_| PackError::BadLength("approach width is not a u8".into()))?;
                    let length = u8::try_from(words[1])
                        .map_err(|_| PackError::BadLength("approach length is not a u8".into()))?;
                    let blocked_sides = u8::try_from(words[2]).map_err(|_| {
                        PackError::BadLength("approach blocked-side mask is not a u8".into())
                    })?;
                    let approach = LocApproach {
                        width,
                        length,
                        blocked_sides,
                    };
                    validate_approach(kind, approach)?;
                    body.approach = Some(approach);
                }
                EdgeAttribute::WalkThrough => body.walk_through = true,
                EdgeAttribute::Sequence => {
                    let sequence = u16::try_from(words[0])
                        .map_err(|_| PackError::BadLength("sequence index is not a u16".into()))?;
                    body.sequence = Some(sequence);
                }
            }
        }
        if body.player_relative && !matches!(kind, TransportKind::Ladder | TransportKind::Stairs) {
            return Err(PackError::BadLength(
                "player-relative landing is only valid for ladders and stairs".into(),
            ));
        }
        if kind == TransportKind::Teleport && body.approach.is_some() {
            return Err(PackError::BadLength(
                "approach geometry is not valid for Teleport".into(),
            ));
        }
        bodies.push(body);
    }

    let mut used = vec![false; bodies.len()];
    let rows = read_row_table(reader, &bodies, &mut used, false)?;
    let teleport_rows = read_row_table(reader, &bodies, &mut used, true)?;
    if let Some(index) = used.iter().position(|is_used| !is_used) {
        return Err(PackError::BadLength(format!(
            "EDGE body {index} has no row"
        )));
    }
    Ok(Edges {
        bodies,
        rows,
        teleport_rows,
    })
}

fn read_tile<R: PackRead>(reader: &mut R) -> Result<WorldTile, PackError> {
    Ok(WorldTile {
        x: read_i32(reader)?,
        z: read_i32(reader)?,
        level: read_i32(reader)?,
    })
}

fn validate_approach(kind: TransportKind, approach: LocApproach) -> Result<(), PackError> {
    if approach.width == 0 || approach.length == 0 {
        return Err(PackError::BadLength(
            "approach geometry dimensions must be positive".into(),
        ));
    }
    if approach.blocked_sides & !0x0f != 0 {
        return Err(PackError::BadLength(format!(
            "approach blocked-side mask {:#04x} exceeds 0x0f",
            approach.blocked_sides
        )));
    }
    if !matches!(
        kind,
        TransportKind::Ladder
            | TransportKind::Stairs
            | TransportKind::AgilityShortcut
            | TransportKind::SpiritTree
    ) {
        return Err(PackError::BadLength(format!(
            "approach geometry is not valid for {kind:?}"
        )));
    }
    Ok(())
}

fn read_row_table<R: PackRead>(
    reader: &mut R,
    bodies: &[EdgeBody],
    used: &mut [bool],
    teleports: bool,
) -> Result<Vec<EdgeRow>, PackError> {
    let row_count = read_u32(reader)? as usize;
    if row_count > reader.remaining() / 8 {
        return Err(PackError::Truncated);
    }
    let mut rows = Vec::with_capacity(row_count);
    for _ in 0..row_count {
        let body_index = read_u32(reader)?;
        let set = read_u32(reader)?;
        let body = bodies.get(body_index as usize).ok_or_else(|| {
            PackError::BadLength(format!("EDGE row references missing body {body_index}"))
        })?;
        if (body.kind == TransportKind::Teleport) != teleports {
            return Err(PackError::BadLength(format!(
                "EDGE {} row references a {:?} body",
                if teleports { "teleport" } else { "ordinary" },
                body.kind
            )));
        }
        used[body_index as usize] = true;
        rows.push(EdgeRow {
            body: body_index,
            set,
        });
    }
    Ok(rows)
}

impl Edges {
    /// Build the compact shared graph directly from the parsed sections.
    pub(super) fn expand(
        self,
        requirements: Requirements,
        tables: Option<crate::transport::StateTables>,
    ) -> Result<TransportGraph, PackError> {
        let vars = tables
            .as_ref()
            .map_or(&[][..], |tables| tables.vars.as_ref());
        let reqs = requirements.into_compact(vars)?;
        for row in self.rows.iter().chain(&self.teleport_rows) {
            if row.set as usize >= reqs.sets.len() {
                return Err(PackError::BadLength(format!(
                    "EDGE row references missing requirement set {}",
                    row.set
                )));
            }
        }
        let mut attrs = vec![(false, None); self.rows.len()];
        for (index, row) in self.rows.iter().enumerate() {
            let body = &self.bodies[row.body as usize];
            attrs[index] = (body.walk_through, body.sequence);
        }
        if tables.is_none()
            && (attrs
                .iter()
                .any(|&(walk, sequence)| walk || sequence.is_some())
                || !reqs.state_conditions.is_empty())
        {
            return Err(PackError::SequenceInvalid {
                fault: super::SequenceFault::SequenceIndex,
            });
        }
        let mut bodies = Vec::with_capacity(self.bodies.len());
        for body in &self.bodies {
            bodies.push(compact_body(body)?);
        }
        let rows = self
            .rows
            .into_iter()
            .map(|row| CompactEdgeRow {
                body: row.body,
                set: row.set,
            })
            .collect::<Vec<_>>()
            .into_boxed_slice();
        let teleport_rows = self
            .teleport_rows
            .into_iter()
            .map(|row| CompactEdgeRow {
                body: row.body,
                set: row.set,
            })
            .collect::<Vec<_>>()
            .into_boxed_slice();
        let mut graph = TransportGraph {
            bodies: bodies.into_boxed_slice(),
            rows,
            teleport_rows,
            reqs,
            ..TransportGraph::default()
        };
        if let Some(tables) = tables {
            let mut state_rows = Vec::new();
            for (index, row) in graph.rows.iter().enumerate() {
                let set = graph.reqs.sets[row.set as usize];
                let conditions = set
                    .state_conditions(&graph.reqs)
                    .iter()
                    .cloned()
                    .map(Condition::State)
                    .collect::<Vec<_>>();
                let (walk_through, sequence) = attrs[index];
                if !conditions.is_empty() || walk_through || sequence.is_some() {
                    state_rows.push((index as u32, conditions, walk_through, sequence));
                }
            }
            graph.install_state(tables, state_rows);
        }
        Ok(graph)
    }
}

fn sequence_fault(fault: super::SequenceFault) -> PackError {
    PackError::SequenceInvalid { fault }
}

fn has_state(edge: crate::transport::EdgeRef<'_>, var: StateVarId, want: u8) -> bool {
    edge.conditions().iter().any(|condition| {
        matches!(condition, Condition::State(term) if term.var == var && term.want == want)
    })
}

fn crossing_takeoff(edge: crate::transport::EdgeRef<'_>) -> Option<WorldTile> {
    if let Some(takeoff) = edge.takeoff() {
        return Some(takeoff);
    }
    if edge.kind() != TransportKind::Door || edge.player_delta().is_some() {
        return None;
    }
    let (dx, dz) = match edge.dir()? {
        DoorDir::N => (0, 1),
        DoorDir::E => (1, 0),
        DoorDir::S => (0, -1),
        DoorDir::W => (-1, 0),
    };
    let at = edge.at();
    if edge.to() == at {
        Some(WorldTile {
            x: at.x - dx,
            z: at.z - dz,
            level: at.level,
        })
    } else if edge.to()
        == (WorldTile {
            x: at.x + dx,
            z: at.z + dz,
            level: at.level,
        })
    {
        Some(at)
    } else {
        None
    }
}

/// Validate every ACTS row against the decoded EDGE rows and the collision
/// owner. A sequence argument or path that cannot describe a real crossing
/// fails closed here, before any route search sees the graph.
pub(super) fn validate_sequences(
    collision: &WorldCollision,
    graph: &TransportGraph,
) -> Result<(), PackError> {
    let Some(tables) = graph.state_tables() else {
        return Ok(());
    };
    for sequence in &tables.sequences {
        let action = tables
            .actions
            .get(usize::from(sequence.action))
            .ok_or(super::SequenceFault::ActionIndex)
            .map_err(sequence_fault)?;
        let path = tables
            .paths
            .get(usize::from(sequence.path))
            .ok_or(super::SequenceFault::PathIndex)
            .map_err(sequence_fault)?;
        if !(2..=64).contains(&path.len()) {
            return Err(sequence_fault(super::SequenceFault::PathLength));
        }
        if path.first() != Some(&action.stand) {
            return Err(sequence_fault(super::SequenceFault::PathStart));
        }
        if !collision.standable(action.stand) {
            return Err(sequence_fault(super::SequenceFault::PathStand));
        }
        if path.iter().any(|tile| tile.level != action.stand.level) {
            return Err(sequence_fault(super::SequenceFault::PathLevel));
        }
        for step in path.windows(2) {
            let delta = (step[1].x - step[0].x, step[1].z - step[0].z);
            if !crate::movement::step_ok(collision, step[0], delta) {
                return Err(sequence_fault(super::SequenceFault::PathStep));
            }
        }
        let crossing = graph
            .edge(sequence.crossing as usize)
            .ok_or(super::SequenceFault::CrossingIndex)
            .map_err(sequence_fault)?;
        let takeoff = crossing_takeoff(crossing)
            .ok_or(super::SequenceFault::PathTakeoff)
            .map_err(sequence_fault)?;
        if path.last() != Some(&takeoff) {
            return Err(sequence_fault(super::SequenceFault::PathTakeoff));
        }
        if crossing.sequence().is_some() {
            return Err(sequence_fault(super::SequenceFault::CrossingRow));
        }
        if !has_state(crossing, action.var, action.to) {
            return Err(sequence_fault(super::SequenceFault::CrossingState));
        }
    }
    for row in 0..graph.edge_count() {
        let edge = graph.edge(row).expect("row in range");
        let Some(sequence_index) = edge.sequence() else {
            continue;
        };
        let sequence = tables
            .sequences
            .get(usize::from(sequence_index))
            .ok_or(super::SequenceFault::SequenceIndex)
            .map_err(sequence_fault)?;
        let action = tables
            .actions
            .get(usize::from(sequence.action))
            .ok_or(super::SequenceFault::ActionIndex)
            .map_err(sequence_fault)?;
        let crossing = graph
            .edge(sequence.crossing as usize)
            .ok_or(super::SequenceFault::CrossingIndex)
            .map_err(sequence_fault)?;
        if edge.takeoff() != Some(action.stand) {
            return Err(sequence_fault(super::SequenceFault::SequenceTakeoff));
        }
        if edge.walk_through() {
            return Err(sequence_fault(super::SequenceFault::SequenceWalkThrough));
        }
        if edge.kind() != crossing.kind()
            || edge.at() != crossing.at()
            || edge.to() != crossing.to()
            || edge.loc_id() != crossing.loc_id()
            || edge.option() != crossing.option()
            || edge.dir() != crossing.dir()
            || edge.open_loc_id() != crossing.open_loc_id()
            || edge.ticks() != action.ticks.saturating_add(crossing.ticks())
        {
            return Err(sequence_fault(super::SequenceFault::SequenceShape));
        }
        if edge
            .conditions()
            .iter()
            .any(|condition| matches!(condition, Condition::State(term) if term.var == action.var))
        {
            return Err(sequence_fault(super::SequenceFault::CrossingRequirement));
        }
    }
    Ok(())
}

fn compact_body(body: &EdgeBody) -> Result<CompactEdgeBody, PackError> {
    let player_delta = if body.player_relative {
        let delta = |to: i32, at: i32| {
            to.checked_sub(at).ok_or_else(|| {
                PackError::BadLength("player-relative displacement overflows i32".into())
            })
        };
        Some(WorldTile {
            x: delta(body.to.x, body.at.x)?,
            z: delta(body.to.z, body.at.z)?,
            level: delta(body.to.level, body.at.level)?,
        })
    } else {
        None
    };
    let mut flags = 0;
    if body.takeoff.is_some() {
        flags |= TAKEOFF_PRESENT;
    }
    if player_delta.is_some() {
        flags |= PLAYER_RELATIVE;
    }
    if body.dir.is_some() {
        flags |= 1 << 2;
    }
    Ok(CompactEdgeBody {
        at: body.at,
        to: body.to,
        takeoff: body.takeoff.unwrap_or(body.at),
        player_delta: player_delta.unwrap_or(WorldTile {
            x: 0,
            z: 0,
            level: 0,
        }),
        loc_id: body.loc_id,
        option: body.option,
        ticks: body.ticks,
        open_loc_id: body.open_loc_id.unwrap_or(NO_OPEN_LOC),
        approach: pack_approach(body.approach),
        kind: body.kind,
        dir: body.dir.unwrap_or(DoorDir::N),
        flags,
        _pad: 0,
    })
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
