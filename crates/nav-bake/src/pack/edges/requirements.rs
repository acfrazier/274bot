//! V21 REQS section encoder: requirement terms, string and set interning,
//! and the wire writer.

use std::collections::HashMap;
use std::sync::Arc;

use api_read::selected::{QuestGate, StageWindow};
use nav_planner::pack::{PackError, TermKind};
use nav_planner::transport::{Condition, TransportEdge};

use super::{add_size, checked_add, checked_u16, checked_u32, checked_u8, reserve};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Word {
    Integer(i32),
    String(u32),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct Term {
    kind: TermKind,
    words: Vec<Word>,
    list: Vec<i32>,
}

#[derive(Default)]
pub(super) struct StringTable {
    pub(super) values: Vec<Arc<str>>,
    indexes: HashMap<Arc<str>, u32>,
}

impl StringTable {
    fn intern(&mut self, text: &str) -> Result<u32, PackError> {
        if text.len() > u16::MAX as usize {
            return Err(PackError::BadLength(
                "REQS string exceeds u16 length".into(),
            ));
        }
        if let Some(index) = self.indexes.get(text) {
            return Ok(*index);
        }
        let index = checked_u32(self.values.len(), "REQS string")?;
        let text: Arc<str> = Arc::from(text);
        self.values.push(Arc::clone(&text));
        self.indexes.insert(text, index);
        Ok(index)
    }
}

#[derive(Default)]
pub(super) struct ReqsBuilder {
    pub(super) strings: StringTable,
    sets: HashMap<Vec<Term>, u32>,
}

impl ReqsBuilder {
    pub(super) fn intern_set(&mut self, terms: Vec<Term>) -> Result<u32, PackError> {
        checked_u16(terms.len(), "REQS set term")?;
        if let Some(index) = self.sets.get(&terms) {
            return Ok(*index);
        }
        let index = checked_u32(self.sets.len(), "REQS set")?;
        self.sets.insert(terms, index);
        Ok(index)
    }

    pub(super) fn ordered_sets(&mut self) -> Result<Vec<Vec<Term>>, PackError> {
        let count = self.sets.len();
        let sets = std::mem::take(&mut self.sets);
        let mut ordered: Vec<Option<Vec<Term>>> = (0..count).map(|_| None).collect();
        for (terms, index) in sets {
            let slot = ordered.get_mut(index as usize).ok_or_else(|| {
                PackError::BadLength("REQS set index is outside the interned table".into())
            })?;
            *slot = Some(terms);
        }
        fill_ordered_sets(ordered)
    }
}

/// Unwrap the ordered set slots into the final term lists.
fn fill_ordered_sets(ordered: Vec<Option<Vec<Term>>>) -> Result<Vec<Vec<Term>>, PackError> {
    let mut sets = Vec::with_capacity(ordered.len());
    for terms in ordered {
        match terms {
            Some(terms) => sets.push(terms),
            None => {
                return Err(PackError::BadLength(
                    "REQS set table has an unassigned index".into(),
                ));
            }
        }
    }
    Ok(sets)
}

pub(super) fn requirement_terms(
    edge: &TransportEdge,
    strings: &mut StringTable,
) -> Result<Vec<Term>, PackError> {
    let mut terms = Vec::new();
    numeric_terms(edge, &mut terms);
    quest_terms(edge, &mut terms, strings)?;
    list_terms(edge, &mut terms);
    gate_terms(edge, strings, &mut terms)?;
    state_terms(edge, &mut terms);
    Ok(terms)
}

/// Skill, item, consumed and return requirement terms.
fn numeric_terms(edge: &TransportEdge, terms: &mut Vec<Term>) {
    for &(skill, level) in &edge.skill_req {
        terms.push(integer_term(TermKind::SkillMin, &[skill, level]));
    }
    for &(item, count) in &edge.item_req {
        terms.push(integer_term(TermKind::HeldMin, &[item, count]));
    }
    for &(item, count) in &edge.consumed_req {
        terms.push(integer_term(TermKind::Consumes, &[item, count]));
    }
    for &(item, count) in &edge.item_returns {
        terms.push(integer_term(TermKind::Returns, &[item, count]));
    }
}

/// Journal-complete quest requirement terms.
fn quest_terms(
    edge: &TransportEdge,
    terms: &mut Vec<Term>,
    strings: &mut StringTable,
) -> Result<(), PackError> {
    for quest in &edge.quest_req {
        terms.push(string_term(
            TermKind::JournalComplete,
            &[strings.intern(quest)?],
        ));
    }
    Ok(())
}

/// Varp, worn, forbidden, members and wildy-max requirement terms.
fn list_terms(edge: &TransportEdge, terms: &mut Vec<Term>) {
    for &(varp, value) in &edge.varp_req {
        terms.push(integer_term(TermKind::VarpMin, &[varp, value]));
    }
    if !edge.worn_req.is_empty() {
        terms.push(Term {
            kind: TermKind::WornAny,
            words: Vec::new(),
            list: edge.worn_req.clone(),
        });
    }
    if !edge.worn_all_req.is_empty() {
        terms.push(Term {
            kind: TermKind::WornAll,
            words: Vec::new(),
            list: edge.worn_all_req.clone(),
        });
    }
    if !edge.forbidden_held.is_empty() {
        terms.push(Term {
            kind: TermKind::AbsentHeld,
            words: Vec::new(),
            list: edge.forbidden_held.clone(),
        });
    }
    if !edge.forbidden_worn.is_empty() {
        terms.push(Term {
            kind: TermKind::AbsentWorn,
            words: Vec::new(),
            list: edge.forbidden_worn.clone(),
        });
    }
    if edge.members_req {
        terms.push(Term {
            kind: TermKind::Members,
            words: Vec::new(),
            list: Vec::new(),
        });
    }
    if let Some(cap) = edge.wildy_cap {
        terms.push(integer_term(TermKind::WildyMax, &[cap]));
    }
}

/// Quest-gate requirement terms.
fn gate_terms(
    edge: &TransportEdge,
    strings: &mut StringTable,
    terms: &mut Vec<Term>,
) -> Result<(), PackError> {
    if let Some(gates) = edge.quest_gates.as_ref() {
        for gate in gates.gates() {
            match gate {
                QuestGate::Complete(quest) => terms.push(string_term(
                    TermKind::QuestComplete,
                    &[strings.intern(&quest.0)?],
                )),
                QuestGate::Window(window) => {
                    terms.push(window_term(TermKind::QuestWindow, window, strings)?);
                }
                QuestGate::WindowOrComplete(window) => {
                    terms.push(window_term(
                        TermKind::QuestWindowOrComplete,
                        window,
                        strings,
                    )?);
                }
            }
        }
    }
    Ok(())
}

/// State-condition requirement terms.
fn state_terms(edge: &TransportEdge, terms: &mut Vec<Term>) {
    if let Some(extra) = edge.extra.as_deref() {
        for condition in &extra.conditions {
            match condition {
                Condition::State(term) => terms.push(integer_term(
                    TermKind::StateIs,
                    &[i32::from(term.var.0), i32::from(term.want)],
                )),
            }
        }
    }
}

fn window_term(
    kind: TermKind,
    window: &StageWindow,
    strings: &mut StringTable,
) -> Result<Term, PackError> {
    let flags = (if window.values.min.is_some() { 1 } else { 0 })
        | (if window.values.max.is_some() { 2 } else { 0 });
    Ok(Term {
        kind,
        words: vec![
            Word::String(strings.intern(&window.quest.0)?),
            Word::String(strings.intern(&window.signal.0)?),
            Word::Integer(flags),
            Word::Integer(window.values.min.unwrap_or(0)),
            Word::Integer(window.values.max.unwrap_or(0)),
        ],
        list: Vec::new(),
    })
}

fn integer_term(kind: TermKind, values: &[i32]) -> Term {
    Term {
        kind,
        words: values.iter().copied().map(Word::Integer).collect(),
        list: Vec::new(),
    }
}

fn string_term(kind: TermKind, values: &[u32]) -> Term {
    Term {
        kind,
        words: values.iter().copied().map(Word::String).collect(),
        list: Vec::new(),
    }
}

pub(super) fn encode_requirements(
    strings: &[Arc<str>],
    sets: &[Vec<Term>],
) -> Result<Vec<u8>, PackError> {
    let (size, total_terms) = checked_requirements_size(strings, sets)?;
    let mut out = Vec::new();
    reserve(&mut out, size, "REQS")?;
    write_reqs_kinds(&mut out)?;
    write_reqs_strings(&mut out, strings)?;
    write_reqs_terms(&mut out, sets, total_terms)?;
    write_reqs_set_table(&mut out, sets)?;
    if out.len() != size {
        return Err(PackError::BadLength(format!(
            "encoded REQS length {} differs from checked size {size}",
            out.len()
        )));
    }
    Ok(out)
}

/// The REQS preflight counts and the total wire size of the section.
fn checked_requirements_size(
    strings: &[Arc<str>],
    sets: &[Vec<Term>],
) -> Result<(usize, usize), PackError> {
    checked_u16(TermKind::ALL.len(), "REQS term kind")?;
    checked_u32(strings.len(), "REQS string")?;
    checked_u32(sets.len(), "REQS set")?;

    let mut total_terms = 0usize;
    for set in sets {
        checked_u16(set.len(), "REQS set term")?;
        total_terms = checked_add(total_terms, set.len(), "REQS term count")?;
    }
    checked_u32(total_terms, "REQS term")?;

    let mut size = checked_kinds_size()?;
    size = checked_strings_size(strings, size)?;
    size = checked_set_terms_size(sets, size)?;
    size = add_size(size, 4 + sets.len() * 6, "REQS set table")?;
    Ok((size, total_terms))
}

/// The wire size of the term-kind table, with its name preflights.
fn checked_kinds_size() -> Result<usize, PackError> {
    let mut size = 2usize;
    for kind in TermKind::ALL {
        let name = kind.name().as_bytes();
        checked_u8(name.len(), "REQS kind name")?;
        size = add_size(
            size,
            1 + name.len() + 2 + kind.word_types().len(),
            "REQS kinds",
        )?;
    }
    Ok(size)
}

/// The wire size of the string table, with its per-string preflights.
fn checked_strings_size(strings: &[Arc<str>], mut size: usize) -> Result<usize, PackError> {
    size = add_size(size, 4, "REQS string count")?;
    for value in strings {
        checked_u16(value.len(), "REQS string")?;
        size = add_size(size, 2 + value.len(), "REQS strings")?;
    }
    Ok(size)
}

/// The wire size of every term record, with per-term validation.
fn checked_set_terms_size(sets: &[Vec<Term>], mut size: usize) -> Result<usize, PackError> {
    size = add_size(size, 4, "REQS term count")?;
    for set in sets {
        for term in set {
            validate_encoded_term(term)?;
            size = add_size(size, 1 + term.words.len() * 4, "REQS term")?;
            if term.kind.list_type() == 1 {
                checked_u16(term.list.len(), "REQS list")?;
                size = add_size(size, 2 + term.list.len() * 4, "REQS list")?;
            }
        }
    }
    Ok(size)
}

/// The term-kind table: name, word types and list type per kind.
fn write_reqs_kinds(out: &mut Vec<u8>) -> Result<(), PackError> {
    out.extend_from_slice(&checked_u16(TermKind::ALL.len(), "REQS term kind")?.to_le_bytes());
    for kind in TermKind::ALL {
        let name = kind.name().as_bytes();
        out.push(checked_u8(name.len(), "REQS kind name")?);
        out.extend_from_slice(name);
        out.push(kind.word_types().len() as u8);
        out.extend_from_slice(kind.word_types());
        out.push(kind.list_type());
    }
    Ok(())
}

/// The interned string table.
fn write_reqs_strings(out: &mut Vec<u8>, strings: &[Arc<str>]) -> Result<(), PackError> {
    out.extend_from_slice(&checked_u32(strings.len(), "REQS string")?.to_le_bytes());
    for value in strings {
        out.extend_from_slice(&checked_u16(value.len(), "REQS string")?.to_le_bytes());
        out.extend_from_slice(value.as_bytes());
    }
    Ok(())
}

/// The term records of every requirement set, preceded by the total count.
fn write_reqs_terms(
    out: &mut Vec<u8>,
    sets: &[Vec<Term>],
    total_terms: usize,
) -> Result<(), PackError> {
    out.extend_from_slice(&checked_u32(total_terms, "REQS term")?.to_le_bytes());
    for set in sets {
        for term in set {
            write_reqs_term(out, term)?;
        }
    }
    Ok(())
}

/// One term record: kind index, words and optional list.
fn write_reqs_term(out: &mut Vec<u8>, term: &Term) -> Result<(), PackError> {
    out.push(term_kind_index(term.kind)?);
    for word in &term.words {
        match word {
            Word::Integer(value) => out.extend_from_slice(&value.to_le_bytes()),
            Word::String(index) => out.extend_from_slice(&index.to_le_bytes()),
        }
    }
    if term.kind.list_type() == 1 {
        out.extend_from_slice(&checked_u16(term.list.len(), "REQS list")?.to_le_bytes());
        for value in &term.list {
            out.extend_from_slice(&value.to_le_bytes());
        }
    }
    Ok(())
}

/// The set table: set count, then first-term offset and term count per set.
fn write_reqs_set_table(out: &mut Vec<u8>, sets: &[Vec<Term>]) -> Result<(), PackError> {
    out.extend_from_slice(&checked_u32(sets.len(), "REQS set")?.to_le_bytes());
    let mut first_term = 0usize;
    for set in sets {
        out.extend_from_slice(&checked_u32(first_term, "REQS first term")?.to_le_bytes());
        out.extend_from_slice(&checked_u16(set.len(), "REQS set term")?.to_le_bytes());
        first_term = checked_add(first_term, set.len(), "REQS first term")?;
    }
    Ok(())
}

fn validate_encoded_term(term: &Term) -> Result<(), PackError> {
    if term.words.len() != term.kind.word_types().len() {
        return Err(PackError::BadLength(format!(
            "{} term has the wrong word count",
            term.kind.name()
        )));
    }
    for (word, word_type) in term.words.iter().zip(term.kind.word_types()) {
        if !matches!(
            (word, word_type),
            (Word::Integer(_), 0) | (Word::String(_), 1)
        ) {
            return Err(PackError::BadLength(format!(
                "{} term has the wrong word type",
                term.kind.name()
            )));
        }
    }
    if term.kind.list_type() == 0 && !term.list.is_empty() {
        return Err(PackError::BadLength(format!(
            "{} term has an unsupported list",
            term.kind.name()
        )));
    }
    Ok(())
}

fn term_kind_index(kind: TermKind) -> Result<u8, PackError> {
    TermKind::ALL
        .iter()
        .position(|candidate| *candidate == kind)
        .and_then(|index| u8::try_from(index).ok())
        .ok_or_else(|| PackError::BadLength("REQS term kind index exceeds u8".into()))
}
