//! V21 REQS and EDGE section encoder.

use std::collections::HashMap;
use std::sync::Arc;

use api::query::loc_approach::LocApproach;
use api::selected::{QuestGate, StageWindow};
use api::snapshot::WorldTile;
use nav_planner::collision::WorldCollision;
use nav_planner::pack::{
    validate_resource_requirements, validate_takeoff_admission, EdgeAttribute, PackError, TermKind,
    MAX_EDGE_ATTRIBUTE_WORDS,
};
use nav_planner::transport::{
    Condition, DoorDir, TransportEdge, TransportGraphBuilder as TransportGraph, TransportKind,
};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Word {
    Integer(i32),
    String(u32),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Term {
    kind: TermKind,
    words: Vec<Word>,
    list: Vec<i32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Body {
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
    approach: Option<(u8, u8, u8)>,
    walk_through: bool,
    sequence: Option<u16>,
}

#[derive(Debug, Clone, Copy)]
struct Row {
    body: u32,
    set: u32,
}

#[derive(Default)]
struct StringTable {
    values: Vec<Arc<str>>,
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
struct ReqsBuilder {
    strings: StringTable,
    sets: HashMap<Vec<Term>, u32>,
}

impl ReqsBuilder {
    fn intern_set(&mut self, terms: Vec<Term>) -> Result<u32, PackError> {
        checked_u16(terms.len(), "REQS set term")?;
        if let Some(index) = self.sets.get(&terms) {
            return Ok(*index);
        }
        let index = checked_u32(self.sets.len(), "REQS set")?;
        self.sets.insert(terms, index);
        Ok(index)
    }

    fn ordered_sets(&mut self) -> Result<Vec<Vec<Term>>, PackError> {
        let count = self.sets.len();
        let sets = std::mem::take(&mut self.sets);
        let mut ordered: Vec<Option<Vec<Term>>> = (0..count).map(|_| None).collect();
        for (terms, index) in sets {
            let slot = ordered.get_mut(index as usize).ok_or_else(|| {
                PackError::BadLength("REQS set index is outside the interned table".into())
            })?;
            *slot = Some(terms);
        }
        ordered
            .into_iter()
            .map(|terms| {
                terms.ok_or_else(|| {
                    PackError::BadLength("REQS set table has an unassigned index".into())
                })
            })
            .collect()
    }
}

/// Encode the graph's requirement and edge tables in section order: REQS, EDGE.
pub(super) fn encode_transport(
    collision: &WorldCollision,
    graph: &TransportGraph,
    state_present: bool,
) -> Result<(Vec<u8>, Vec<u8>), PackError> {
    let mut reqs = ReqsBuilder::default();
    reqs.intern_set(Vec::new())?;
    if !state_present
        && graph.edges.iter().chain(&graph.teleports).any(|edge| {
            edge.extra.as_ref().is_some_and(|extra| {
                !extra.conditions.is_empty() || extra.walk_through || extra.sequence.is_some()
            })
        })
    {
        return Err(PackError::BadLength(
            "state edge attributes require STAT and ACTS".into(),
        ));
    }

    let mut bodies = Vec::new();
    let mut body_indexes = HashMap::new();
    let mut rows = Vec::new();
    let mut teleport_rows = Vec::new();

    for (index, edge) in graph.edges.iter().enumerate() {
        if edge.kind == TransportKind::Teleport {
            return Err(PackError::BadLength(
                "teleport edge appears in the ordinary edge list".into(),
            ));
        }
        let approach = graph.approaches.get(index).copied().flatten();
        validate_edge(collision, edge, approach)?;
        let body = body_from_edge(edge, approach)?;
        let body_index = intern_body(body, &mut bodies, &mut body_indexes)?;
        let terms = requirement_terms(edge, &mut reqs.strings)?;
        let set = reqs.intern_set(terms)?;
        rows.push(Row {
            body: body_index,
            set,
        });
    }

    for edge in &graph.teleports {
        if edge.kind != TransportKind::Teleport {
            return Err(PackError::BadLength(
                "non-teleport edge appears in the teleport list".into(),
            ));
        }
        validate_edge(collision, edge, None)?;
        let body = body_from_edge(edge, None)?;
        let body_index = intern_body(body, &mut bodies, &mut body_indexes)?;
        let terms = requirement_terms(edge, &mut reqs.strings)?;
        let set = reqs.intern_set(terms)?;
        teleport_rows.push(Row {
            body: body_index,
            set,
        });
    }

    let sets = reqs.ordered_sets()?;
    let reqs_bytes = encode_requirements(&reqs.strings.values, &sets)?;
    let edges_bytes = encode_edges(&bodies, &rows, &teleport_rows)?;
    Ok((reqs_bytes, edges_bytes))
}

fn validate_edge(
    collision: &WorldCollision,
    edge: &TransportEdge,
    approach: Option<LocApproach>,
) -> Result<(), PackError> {
    if edge.player_delta.is_some()
        && !matches!(edge.kind, TransportKind::Ladder | TransportKind::Stairs)
    {
        return Err(PackError::BadLength(
            "player-relative landing is only valid for ladders and stairs".into(),
        ));
    }
    if edge.open_loc_id == Some(-1) {
        return Err(PackError::BadLength(
            "open_loc -1 is reserved for an absent value".into(),
        ));
    }
    if edge.wildy_cap.is_some_and(|cap| cap < 0) {
        return Err(PackError::BadLength(
            "wildy_max must be a non-negative level".into(),
        ));
    }
    if let Some(approach) = approach {
        validate_approach(edge.kind, approach)?;
    }
    if let Some(takeoff) = edge.takeoff {
        if edge
            .extra
            .as_ref()
            .is_some_and(|extra| extra.sequence.is_some())
        {
            if !collision.standable(takeoff) {
                return Err(PackError::BadLength(
                    "sequence stand takeoff is not standable".into(),
                ));
            }
        } else {
            validate_takeoff_admission(collision, edge, takeoff, approach)?;
        }
    }
    validate_resource_requirements(edge)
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

fn body_from_edge(edge: &TransportEdge, approach: Option<LocApproach>) -> Result<Body, PackError> {
    let to = edge
        .landing_from(edge.at)
        .ok_or_else(|| PackError::BadLength("transport landing overflows its anchor".into()))?;
    Ok(Body {
        kind: edge.kind,
        at: edge.at,
        to,
        loc_id: edge.loc_id,
        option: edge.option,
        ticks: edge.ticks,
        takeoff: edge.takeoff,
        player_relative: edge.player_delta.is_some(),
        dir: edge.dir,
        open_loc_id: edge.open_loc_id,
        approach: approach.map(|value| (value.width, value.length, value.blocked_sides)),
        walk_through: edge
            .extra
            .as_deref()
            .is_some_and(|extra| extra.walk_through),
        sequence: edge.extra.as_deref().and_then(|extra| extra.sequence),
    })
}

fn intern_body(
    body: Body,
    bodies: &mut Vec<Body>,
    indexes: &mut HashMap<Body, u32>,
) -> Result<u32, PackError> {
    if let Some(index) = indexes.get(&body) {
        return Ok(*index);
    }
    let index = checked_u32(bodies.len(), "EDGE body")?;
    bodies.push(body);
    indexes.insert(body, index);
    Ok(index)
}

fn requirement_terms(
    edge: &TransportEdge,
    strings: &mut StringTable,
) -> Result<Vec<Term>, PackError> {
    let mut terms = Vec::new();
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
    for quest in &edge.quest_req {
        terms.push(string_term(
            TermKind::JournalComplete,
            &[strings.intern(quest)?],
        ));
    }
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
    Ok(terms)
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

fn encode_requirements(strings: &[Arc<str>], sets: &[Vec<Term>]) -> Result<Vec<u8>, PackError> {
    checked_u16(TermKind::ALL.len(), "REQS term kind")?;
    checked_u32(strings.len(), "REQS string")?;
    checked_u32(sets.len(), "REQS set")?;

    let mut total_terms = 0usize;
    for set in sets {
        checked_u16(set.len(), "REQS set term")?;
        total_terms = checked_add(total_terms, set.len(), "REQS term count")?;
    }
    checked_u32(total_terms, "REQS term")?;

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
    size = add_size(size, 4, "REQS string count")?;
    for value in strings {
        checked_u16(value.len(), "REQS string")?;
        size = add_size(size, 2 + value.len(), "REQS strings")?;
    }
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
    size = add_size(size, 4 + sets.len() * 6, "REQS set table")?;
    let mut out = Vec::new();
    reserve(&mut out, size, "REQS")?;
    out.extend_from_slice(&checked_u16(TermKind::ALL.len(), "REQS term kind")?.to_le_bytes());
    for kind in TermKind::ALL {
        let name = kind.name().as_bytes();
        out.push(checked_u8(name.len(), "REQS kind name")?);
        out.extend_from_slice(name);
        out.push(kind.word_types().len() as u8);
        out.extend_from_slice(kind.word_types());
        out.push(kind.list_type());
    }
    out.extend_from_slice(&checked_u32(strings.len(), "REQS string")?.to_le_bytes());
    for value in strings {
        out.extend_from_slice(&checked_u16(value.len(), "REQS string")?.to_le_bytes());
        out.extend_from_slice(value.as_bytes());
    }
    out.extend_from_slice(&checked_u32(total_terms, "REQS term")?.to_le_bytes());
    for set in sets {
        for term in set {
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
        }
    }
    out.extend_from_slice(&checked_u32(sets.len(), "REQS set")?.to_le_bytes());
    let mut first_term = 0usize;
    for set in sets {
        out.extend_from_slice(&checked_u32(first_term, "REQS first term")?.to_le_bytes());
        out.extend_from_slice(&checked_u16(set.len(), "REQS set term")?.to_le_bytes());
        first_term = checked_add(first_term, set.len(), "REQS first term")?;
    }
    if out.len() != size {
        return Err(PackError::BadLength(format!(
            "encoded REQS length {} differs from checked size {size}",
            out.len()
        )));
    }
    Ok(out)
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

fn encode_edges(bodies: &[Body], rows: &[Row], teleports: &[Row]) -> Result<Vec<u8>, PackError> {
    checked_u16(EdgeAttribute::ALL.len(), "EDGE attribute")?;
    checked_u32(bodies.len(), "EDGE body")?;
    checked_u32(rows.len(), "EDGE row")?;
    checked_u32(teleports.len(), "EDGE teleport row")?;

    let mut size = 2usize;
    for attribute in EdgeAttribute::ALL {
        let name = attribute.name().as_bytes();
        checked_u8(name.len(), "EDGE attribute name")?;
        if attribute.words() > MAX_EDGE_ATTRIBUTE_WORDS {
            return Err(PackError::BadLength(format!(
                "EDGE attribute {} exceeds six words",
                attribute.name()
            )));
        }
        size = add_size(size, 2 + name.len(), "EDGE attributes")?;
    }
    size = add_size(size, 4, "EDGE body count")?;
    for body in bodies {
        let attr_count = body_attribute_count(*body);
        checked_u8(attr_count, "EDGE body attribute")?;
        size = add_size(size, 38, "EDGE body")?;
        for attribute in EdgeAttribute::ALL {
            if body_has_attribute(*body, attribute) {
                size = add_size(
                    size,
                    1 + usize::from(attribute.words()) * 4,
                    "EDGE body attribute",
                )?;
            }
        }
    }
    size = add_size(
        size,
        4 + rows.len() * 8 + 4 + teleports.len() * 8,
        "EDGE rows",
    )?;

    let mut out = Vec::new();
    reserve(&mut out, size, "EDGE")?;
    out.extend_from_slice(&checked_u16(EdgeAttribute::ALL.len(), "EDGE attribute")?.to_le_bytes());
    for attribute in EdgeAttribute::ALL {
        let name = attribute.name().as_bytes();
        out.push(checked_u8(name.len(), "EDGE attribute name")?);
        out.extend_from_slice(name);
        out.push(attribute.words());
    }
    out.extend_from_slice(&checked_u32(bodies.len(), "EDGE body")?.to_le_bytes());
    for body in bodies {
        out.push(kind_to_wire(body.kind)?);
        for value in [
            body.at.x,
            body.at.z,
            body.at.level,
            body.to.x,
            body.to.z,
            body.to.level,
            body.loc_id,
            body.option,
            body.ticks,
        ] {
            out.extend_from_slice(&value.to_le_bytes());
        }
        out.push(checked_u8(
            body_attribute_count(*body),
            "EDGE body attribute",
        )?);
        for (index, attribute) in EdgeAttribute::ALL.into_iter().enumerate() {
            if !body_has_attribute(*body, attribute) {
                continue;
            }
            out.push(index as u8);
            match attribute {
                EdgeAttribute::Takeoff => {
                    let tile = body.takeoff.expect("presence checked");
                    for value in [tile.x, tile.z, tile.level] {
                        out.extend_from_slice(&value.to_le_bytes());
                    }
                }
                EdgeAttribute::PlayerRelative => {}
                EdgeAttribute::Dir => out.extend_from_slice(
                    &i32::from(dir_to_wire(body.dir.expect("presence checked"))).to_le_bytes(),
                ),
                EdgeAttribute::OpenLoc => out
                    .extend_from_slice(&body.open_loc_id.expect("presence checked").to_le_bytes()),
                EdgeAttribute::Approach => {
                    let (width, length, blocked_sides) = body.approach.expect("presence checked");
                    for value in [width, length, blocked_sides] {
                        out.extend_from_slice(&i32::from(value).to_le_bytes());
                    }
                }
                EdgeAttribute::WalkThrough => {}
                EdgeAttribute::Sequence => out.extend_from_slice(
                    &i32::from(body.sequence.expect("presence checked")).to_le_bytes(),
                ),
            }
        }
    }
    write_rows(&mut out, rows)?;
    write_rows(&mut out, teleports)?;
    if out.len() != size {
        return Err(PackError::BadLength(format!(
            "encoded EDGE length {} differs from checked size {size}",
            out.len()
        )));
    }
    Ok(out)
}

fn body_attribute_count(body: Body) -> usize {
    usize::from(u8::from(body.takeoff.is_some()))
        + usize::from(u8::from(body.player_relative))
        + usize::from(u8::from(body.dir.is_some()))
        + usize::from(u8::from(body.open_loc_id.is_some()))
        + usize::from(u8::from(body.approach.is_some()))
        + usize::from(u8::from(body.walk_through))
        + usize::from(u8::from(body.sequence.is_some()))
}

fn body_has_attribute(body: Body, attribute: EdgeAttribute) -> bool {
    match attribute {
        EdgeAttribute::Takeoff => body.takeoff.is_some(),
        EdgeAttribute::PlayerRelative => body.player_relative,
        EdgeAttribute::Dir => body.dir.is_some(),
        EdgeAttribute::OpenLoc => body.open_loc_id.is_some(),
        EdgeAttribute::Approach => body.approach.is_some(),
        EdgeAttribute::WalkThrough => body.walk_through,
        EdgeAttribute::Sequence => body.sequence.is_some(),
    }
}

fn write_rows(out: &mut Vec<u8>, rows: &[Row]) -> Result<(), PackError> {
    out.extend_from_slice(&checked_u32(rows.len(), "EDGE row")?.to_le_bytes());
    for row in rows {
        out.extend_from_slice(&row.body.to_le_bytes());
        out.extend_from_slice(&row.set.to_le_bytes());
    }
    Ok(())
}

fn kind_to_wire(kind: TransportKind) -> Result<u8, PackError> {
    match kind {
        TransportKind::Door => Ok(0),
        TransportKind::Ladder => Ok(1),
        TransportKind::Stairs => Ok(2),
        TransportKind::Boat => Ok(3),
        TransportKind::Teleport => Ok(4),
        TransportKind::AgilityShortcut => Ok(5),
        TransportKind::Glider => Ok(6),
        TransportKind::SpiritTree => Ok(7),
        TransportKind::Npc => Ok(8),
        TransportKind::EssenceExit => Err(PackError::BadLength(
            "the essence return is synthesized at runtime and cannot be packed".into(),
        )),
    }
}

fn dir_to_wire(dir: DoorDir) -> u8 {
    match dir {
        DoorDir::N => 1,
        DoorDir::E => 2,
        DoorDir::S => 3,
        DoorDir::W => 4,
    }
}

fn checked_u8(value: usize, what: &str) -> Result<u8, PackError> {
    u8::try_from(value).map_err(|_| PackError::BadLength(format!("{what} count exceeds u8")))
}

fn checked_u16(value: usize, what: &str) -> Result<u16, PackError> {
    u16::try_from(value).map_err(|_| PackError::BadLength(format!("{what} count exceeds u16")))
}

fn checked_u32(value: usize, what: &str) -> Result<u32, PackError> {
    u32::try_from(value).map_err(|_| PackError::BadLength(format!("{what} count exceeds u32")))
}

fn checked_add(value: usize, extra: usize, what: &str) -> Result<usize, PackError> {
    value
        .checked_add(extra)
        .ok_or_else(|| PackError::BadLength(format!("{what} size overflows usize")))
}

fn add_size(total: usize, extra: usize, what: &str) -> Result<usize, PackError> {
    checked_add(total, extra, what)
}

fn reserve(out: &mut Vec<u8>, size: usize, section: &str) -> Result<(), PackError> {
    out.try_reserve_exact(size).map_err(|error| {
        PackError::BadLength(format!(
            "cannot reserve {size} bytes for {section}: {error}"
        ))
    })
}
