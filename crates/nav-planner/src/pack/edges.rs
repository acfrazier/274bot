//! V21 transport requirement and edge sections.

use std::collections::HashSet;
use std::sync::Arc;

use api::query::loc_approach::LocApproach;
use api::selected::{FactKey, FactStrings, InclusiveRange, QuestGate, StageWindow};
use api::snapshot::WorldTile;

use crate::quest_gates::QuestGates;
use crate::transport::{DoorDir, TransportEdge, TransportGraph, TransportKind};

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
}

impl TermKind {
    /// The canonical kind-table order written by nav-bake.
    pub const ALL: [Self; 15] = [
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
}

impl EdgeAttribute {
    /// The canonical attribute-table order written by nav-bake.
    pub const ALL: [Self; 5] = [
        Self::Takeoff,
        Self::PlayerRelative,
        Self::Dir,
        Self::OpenLoc,
        Self::Approach,
    ];

    /// Canonical wire name.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Takeoff => "takeoff",
            Self::PlayerRelative => "player_relative",
            Self::Dir => "dir",
            Self::OpenLoc => "open_loc",
            Self::Approach => "approach",
        }
    }

    /// Word width in the EDGE attribute declaration.
    pub const fn words(self) -> u8 {
        match self {
            Self::Takeoff | Self::Approach => 3,
            Self::PlayerRelative => 0,
            Self::Dir | Self::OpenLoc => 1,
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
    counts: [usize; TermKind::ALL.len()],
}

/// Parsed REQS section, retained until EDGE rows have been read.
pub(super) struct Requirements {
    terms: Vec<Term>,
    sets: Vec<TermRun>,
}

impl Requirements {
    fn expand_row(&self, body: &EdgeBody, index: u32) -> Result<TransportEdge, PackError> {
        let run = &self.sets[index as usize];
        expand_row(body, &self.terms[run.first..run.end], &run.counts)
    }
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
        // Count once per set so every expanded row has the exact capacities
        // its individual field counts supplied before the container cutover.
        let mut counts = [0; TermKind::ALL.len()];
        for term in &terms[first..end] {
            counts[term.kind as usize] += if term.kind.list_type() == INTEGER_LIST {
                term.list.len()
            } else {
                1
            };
        }
        sets.push(TermRun { first, end, counts });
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
    /// Expand shared bodies and requirement sets into today's owned runtime
    /// graph. Each row gets a fresh QuestGates owner while its FactKeys remain
    /// shared through the decode-local FactStrings interner.
    pub(super) fn expand(self, requirements: Requirements) -> Result<TransportGraph, PackError> {
        for row in self.rows.iter().chain(&self.teleport_rows) {
            if row.set as usize >= requirements.sets.len() {
                return Err(PackError::BadLength(format!(
                    "EDGE row references missing requirement set {}",
                    row.set
                )));
            }
        }
        let total_rows = self
            .rows
            .len()
            .checked_add(self.teleport_rows.len())
            .ok_or_else(|| PackError::BadLength("EDGE row count overflows usize".into()))?;
        let mut graph = TransportGraph {
            // Match the legacy decoder's retained allocation shape: both
            // vectors reserve for all rows; teleports still grow by push.
            edges: Vec::with_capacity(total_rows),
            approaches: Vec::with_capacity(total_rows),
            ..TransportGraph::default()
        };
        for row in self.rows {
            let body = &self.bodies[row.body as usize];
            let edge = requirements.expand_row(body, row.set)?;
            graph.edges.push(edge);
            graph.approaches.push(body.approach);
        }
        for row in self.teleport_rows {
            let body = &self.bodies[row.body as usize];
            graph
                .teleports
                .push(requirements.expand_row(body, row.set)?);
        }
        Ok(graph)
    }
}

fn expand_row(
    body: &EdgeBody,
    terms: &[Term],
    counts: &[usize; TermKind::ALL.len()],
) -> Result<TransportEdge, PackError> {
    let capacity = |kind: TermKind| counts[kind as usize];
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
    let mut edge = TransportEdge {
        kind: body.kind,
        at: body.at,
        to: body.to,
        takeoff: body.takeoff,
        player_delta,
        loc_id: body.loc_id,
        option: body.option,
        ticks: body.ticks,
        dir: body.dir,
        open_loc_id: body.open_loc_id,
        skill_req: Vec::with_capacity(capacity(TermKind::SkillMin)),
        item_req: Vec::with_capacity(capacity(TermKind::HeldMin)),
        consumed_req: Vec::with_capacity(capacity(TermKind::Consumes)),
        item_returns: Vec::with_capacity(capacity(TermKind::Returns)),
        quest_req: Vec::with_capacity(capacity(TermKind::JournalComplete)),
        varp_req: Vec::with_capacity(capacity(TermKind::VarpMin)),
        worn_req: Vec::with_capacity(capacity(TermKind::WornAny)),
        worn_all_req: Vec::with_capacity(capacity(TermKind::WornAll)),
        forbidden_held: Vec::with_capacity(capacity(TermKind::AbsentHeld)),
        forbidden_worn: Vec::with_capacity(capacity(TermKind::AbsentWorn)),
        members_req: false,
        wildy_cap: None,
        quest_gates: None,
    };
    let mut quest_gates = Vec::with_capacity(
        capacity(TermKind::QuestComplete)
            + capacity(TermKind::QuestWindow)
            + capacity(TermKind::QuestWindowOrComplete),
    );
    let mut has_worn_any = false;
    for term in terms {
        match term.kind {
            TermKind::SkillMin => edge
                .skill_req
                .push((term.words[0].integer(), term.words[1].integer())),
            TermKind::HeldMin => edge
                .item_req
                .push((term.words[0].integer(), term.words[1].integer())),
            TermKind::Consumes => {
                edge.consumed_req
                    .push((term.words[0].integer(), term.words[1].integer()));
            }
            TermKind::Returns => {
                edge.item_returns
                    .push((term.words[0].integer(), term.words[1].integer()));
            }
            TermKind::JournalComplete => edge.quest_req.push(term.words[0].string().to_string()),
            TermKind::VarpMin => edge
                .varp_req
                .push((term.words[0].integer(), term.words[1].integer())),
            TermKind::WornAny => {
                if has_worn_any {
                    return Err(PackError::BadLength(
                        "multiple worn_any terms cannot be represented by one edge field".into(),
                    ));
                }
                has_worn_any = true;
                edge.worn_req.extend_from_slice(&term.list);
            }
            TermKind::WornAll => edge.worn_all_req.extend_from_slice(&term.list),
            TermKind::AbsentHeld => edge.forbidden_held.extend_from_slice(&term.list),
            TermKind::AbsentWorn => edge.forbidden_worn.extend_from_slice(&term.list),
            TermKind::Members => edge.members_req = true,
            TermKind::WildyMax => {
                let cap = term.words[0].integer();
                edge.wildy_cap = Some(edge.wildy_cap.map_or(cap, |old| old.min(cap)));
            }
            TermKind::QuestComplete => quest_gates.push(QuestGate::Complete(FactKey(Arc::clone(
                term.words[0].string(),
            )))),
            TermKind::QuestWindow | TermKind::QuestWindowOrComplete => {
                let window = stage_window(term);
                quest_gates.push(if term.kind == TermKind::QuestWindow {
                    QuestGate::Window(window)
                } else {
                    QuestGate::WindowOrComplete(window)
                });
            }
        }
    }
    if !quest_gates.is_empty() {
        edge.quest_gates = Some(
            QuestGates::new(quest_gates)
                .map_err(|error| PackError::BadLength(error.to_string()))?,
        );
    }
    super::validate_resource_requirements(&edge)?;
    Ok(edge)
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
