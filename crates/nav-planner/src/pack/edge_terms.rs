//! REQS section decoding: the kind table, string table, term bodies and the
//! set ranges that group terms into requirement sets.

use std::collections::HashSet;
use std::sync::Arc;

use api_read::selected::FactStrings;

use super::requirements::{Requirements, Term, TermRun, Word};
use super::term_kinds::{TermKind, INTEGER_LIST, INTEGER_WORD, MAX_TERM_WORDS, STRING_WORD};
use super::{read_i32, read_u16, read_u32, read_u8, PackError, PackRead};

/// Read a REQS section. String-word indexes are resolved here, while row-to-set
/// references remain deferred until EDGE has also been read.
pub(super) fn read_requirements<R: PackRead>(
    reader: &mut R,
    strings: &mut FactStrings,
) -> Result<Requirements, PackError> {
    let kinds = read_kind_table(reader)?;
    let string_table = read_string_table(reader)?;
    let terms = read_terms(reader, &kinds, &string_table, strings)?;
    let sets = read_set_table(reader, terms.len())?;
    Ok(Requirements::new(terms, sets))
}

fn read_kind_table<R: PackRead>(reader: &mut R) -> Result<Vec<TermKind>, PackError> {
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
    Ok(kinds)
}

fn read_string_table<R: PackRead>(reader: &mut R) -> Result<Vec<Arc<str>>, PackError> {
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
    Ok(string_table)
}

fn read_terms<R: PackRead>(
    reader: &mut R,
    kinds: &[TermKind],
    string_table: &[Arc<str>],
    strings: &mut FactStrings,
) -> Result<Vec<Term>, PackError> {
    let term_count = read_u32(reader)? as usize;
    let mut terms = Vec::with_capacity(term_count.min(reader.remaining()));
    for _ in 0..term_count {
        let term = read_term(reader, kinds, string_table, strings)?;
        terms.push(term);
    }
    Ok(terms)
}

fn read_term<R: PackRead>(
    reader: &mut R,
    kinds: &[TermKind],
    string_table: &[Arc<str>],
    strings: &mut FactStrings,
) -> Result<Term, PackError> {
    let kind_index = read_u8(reader)? as usize;
    let kind = *kinds.get(kind_index).ok_or_else(|| {
        PackError::BadLength(format!("REQS term references missing kind {kind_index}"))
    })?;
    let mut words = Vec::with_capacity(kind.word_types().len());
    for (index, word_type) in kind.word_types().iter().copied().enumerate() {
        words.push(read_word(reader, kind, word_type, string_table, strings)?);
        debug_assert_eq!(index, words.len() - 1);
    }
    let list = read_term_list(reader, kind)?;
    let term = Term { kind, words, list };
    validate_term(&term)?;
    Ok(term)
}

fn read_word<R: PackRead>(
    reader: &mut R,
    kind: TermKind,
    word_type: u8,
    string_table: &[Arc<str>],
    strings: &mut FactStrings,
) -> Result<Word, PackError> {
    match word_type {
        INTEGER_WORD => Ok(Word::Integer(read_i32(reader)?)),
        STRING_WORD => {
            let string_index = read_u32(reader)?;
            let value =
                string_table
                    .get(string_index as usize)
                    .ok_or_else(|| PackError::StringIndex {
                        kind: kind.name().into(),
                        index: string_index,
                    })?;
            let value = if matches!(
                kind,
                TermKind::QuestComplete | TermKind::QuestWindow | TermKind::QuestWindowOrComplete
            ) {
                strings.intern(value)
            } else {
                Arc::clone(value)
            };
            Ok(Word::String(value))
        }
        _ => Err(unknown_term_kind(kind.name())),
    }
}

fn read_term_list<R: PackRead>(reader: &mut R, kind: TermKind) -> Result<Vec<i32>, PackError> {
    if kind.list_type() != INTEGER_LIST {
        return Ok(Vec::new());
    }
    let count = read_u16(reader)? as usize;
    let byte_len = count.checked_mul(4).ok_or(PackError::Truncated)?;
    if byte_len > reader.remaining() {
        return Err(PackError::Truncated);
    }
    let mut values = Vec::with_capacity(count);
    for _ in 0..count {
        values.push(read_i32(reader)?);
    }
    Ok(values)
}

fn read_set_table<R: PackRead>(
    reader: &mut R,
    term_count: usize,
) -> Result<Vec<TermRun>, PackError> {
    let set_count = read_u32(reader)? as usize;
    if set_count == 0 {
        return Err(PackError::BadLength(
            "REQS must contain empty requirement set 0".into(),
        ));
    }
    let mut sets = Vec::with_capacity(set_count.min(reader.remaining() / 6));
    for index in 0..set_count {
        sets.push(read_set_run(reader, index, term_count)?);
    }
    Ok(sets)
}

fn read_set_run<R: PackRead>(
    reader: &mut R,
    index: usize,
    term_count: usize,
) -> Result<TermRun, PackError> {
    let first = read_u32(reader)? as usize;
    let len = read_u16(reader)? as usize;
    let end = first
        .checked_add(len)
        .ok_or_else(|| PackError::BadLength("requirement set term range overflows".into()))?;
    if end > term_count {
        return Err(PackError::BadLength(format!(
            "requirement set {index} exceeds the term table"
        )));
    }
    if index == 0 && (first != 0 || len != 0) {
        return Err(PackError::BadLength(
            "REQS requirement set 0 must be empty".into(),
        ));
    }
    Ok(TermRun { first, end })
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
        TermKind::QuestWindow | TermKind::QuestWindowOrComplete => validate_quest_window(term),
        _ => Ok(()),
    }
}

fn validate_quest_window(term: &Term) -> Result<(), PackError> {
    let quest = term.words[0].string();
    let signal = term.words[1].string();
    if quest.is_empty() || signal.is_empty() {
        return Err(PackError::BadLength(
            "quest window keys must not be empty".into(),
        ));
    }
    let flags = term.words[2].integer();
    validate_window_flags(flags)?;
    let min_value = term.words[3].integer();
    let max_value = term.words[4].integer();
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

fn validate_window_flags(flags: i32) -> Result<(), PackError> {
    if flags < 0 || flags & !0x03 != 0 {
        return Err(PackError::BadLength(format!(
            "quest window bound flags {flags} exceed 0x03"
        )));
    }
    Ok(())
}

fn unknown_term_kind(name: &str) -> PackError {
    PackError::UnknownTermKind { name: name.into() }
}

pub(super) fn read_name<R: PackRead>(reader: &mut R, what: &str) -> Result<Box<str>, PackError> {
    let len = read_u8(reader)? as usize;
    let mut bytes = vec![0; len];
    reader.read_bytes_exact(&mut bytes)?;
    String::from_utf8(bytes)
        .map(String::into_boxed_str)
        .map_err(|_| PackError::BadLength(format!("{what} name is not UTF-8")))
}
