use nav_planner::pack::{PackError, SectionId};
use nav_planner::transport::{EdgeFacts, TransportEdge, TransportGraphBuilder as TransportGraph};

use super::container::{map_section, replace_section};

#[derive(Clone)]
struct KindRecord {
    name: String,
    start: usize,
    shape_start: usize,
    end: usize,
    word_count: usize,
    list_type: u8,
}

struct TermRecord {
    kind_index: usize,
    kind_name: String,
    kind_byte: usize,
    word_offsets: Vec<usize>,
}

struct ReqsLayout {
    kinds: Vec<KindRecord>,
    registry_end: usize,
    string_count: u32,
    terms: Vec<TermRecord>,
}

fn read_u16(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes(bytes[at..at + 2].try_into().unwrap())
}

fn read_u32(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}

fn write_u32(bytes: &mut [u8], at: usize, value: u32) {
    bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

fn layout(reqs: &[u8]) -> ReqsLayout {
    let kind_count = usize::from(read_u16(reqs, 0));
    let mut cursor = 2;
    let mut kinds = Vec::with_capacity(kind_count);
    for _ in 0..kind_count {
        let start = cursor;
        let name_len = usize::from(reqs[cursor]);
        cursor += 1;
        let name = std::str::from_utf8(&reqs[cursor..cursor + name_len])
            .unwrap()
            .to_owned();
        cursor += name_len;
        let shape_start = cursor;
        let word_count = usize::from(reqs[cursor]);
        cursor += 1;
        cursor += word_count;
        let list_type = reqs[cursor];
        cursor += 1;
        kinds.push(KindRecord {
            name,
            start,
            shape_start,
            end: cursor,
            word_count,
            list_type,
        });
    }
    let registry_end = cursor;
    let string_count = read_u32(reqs, cursor);
    cursor += 4;
    for _ in 0..string_count {
        let len = usize::from(read_u16(reqs, cursor));
        cursor += 2 + len;
    }
    let term_count = read_u32(reqs, cursor) as usize;
    cursor += 4;
    let mut terms = Vec::with_capacity(term_count);
    for _ in 0..term_count {
        let kind_byte = cursor;
        let kind_index = usize::from(reqs[cursor]);
        cursor += 1;
        let kind = &kinds[kind_index];
        let word_offsets = (0..kind.word_count)
            .map(|_| {
                let at = cursor;
                cursor += 4;
                at
            })
            .collect();
        if kind.list_type == 1 {
            let list_count = usize::from(read_u16(reqs, cursor));
            cursor += 2 + list_count * 4;
        }
        terms.push(TermRecord {
            kind_index,
            kind_name: kind.name.clone(),
            kind_byte,
            word_offsets,
        });
    }
    let set_count = read_u32(reqs, cursor) as usize;
    cursor += 4 + set_count * 6;
    assert_eq!(
        cursor,
        reqs.len(),
        "REQS section fixture has trailing bytes"
    );
    ReqsLayout {
        kinds,
        registry_end,
        string_count,
        terms,
    }
}

fn reqs_body(pack: &[u8]) -> Vec<u8> {
    super::container::sections(pack)
        .into_iter()
        .find(|section| section.id == SectionId(*b"REQS"))
        .expect("REQS section exists")
        .body
}

fn mutate_kind(
    pack: &[u8],
    kind_name: &str,
    mutate: impl FnOnce(&mut [u8], &KindRecord),
) -> Vec<u8> {
    map_section(pack, SectionId(*b"REQS"), |body| {
        let parsed = layout(body);
        let record = parsed
            .kinds
            .iter()
            .find(|kind| kind.name == kind_name)
            .expect("term kind exists in fixture");
        let mut changed = body.to_vec();
        mutate(&mut changed, record);
        changed
    })
}

pub(super) fn rename_kind(pack: &[u8], from: &str, to: &str) -> Vec<u8> {
    let reqs = reqs_body(pack);
    let parsed = layout(&reqs);
    let record = parsed
        .kinds
        .iter()
        .find(|kind| kind.name == from)
        .expect("term kind exists in fixture");
    let mut changed = Vec::with_capacity(reqs.len() + to.len());
    changed.extend_from_slice(&reqs[..record.start]);
    changed.push(u8::try_from(to.len()).unwrap());
    changed.extend_from_slice(to.as_bytes());
    changed.extend_from_slice(&reqs[record.shape_start..]);
    replace_section(pack, SectionId(*b"REQS"), changed)
}

fn reorder_registry(pack: &[u8]) -> Vec<u8> {
    let reqs = reqs_body(pack);
    let parsed = layout(&reqs);
    let mut changed = Vec::with_capacity(reqs.len());
    changed.extend_from_slice(&reqs[..2]);
    for kind in parsed.kinds.iter().rev() {
        changed.extend_from_slice(&reqs[kind.start..kind.end]);
    }
    changed.extend_from_slice(&reqs[parsed.registry_end..]);
    let count = parsed.kinds.len();
    for term in &parsed.terms {
        changed[term.kind_byte] = u8::try_from(count - 1 - term.kind_index).unwrap();
    }
    replace_section(pack, SectionId(*b"REQS"), changed)
}

fn term_word_offset(pack: &[u8], kind_name: &str, word: usize) -> usize {
    let parsed = layout(&reqs_body(pack));
    let term = parsed
        .terms
        .iter()
        .find(|term| term.kind_name == kind_name)
        .expect("term kind exists in fixture");
    *term
        .word_offsets
        .get(word)
        .expect("word index is in the term shape")
}

pub(super) fn mutate_term_word(pack: &[u8], kind_name: &str, word: usize, value: u32) -> Vec<u8> {
    let offset = term_word_offset(pack, kind_name, word);
    map_section(pack, SectionId(*b"REQS"), |body| {
        let mut changed = body.to_vec();
        write_u32(&mut changed, offset, value);
        changed
    })
}

pub(super) fn mutate_term_kind(pack: &[u8], from: &str, to: &str) -> Vec<u8> {
    let reqs = reqs_body(pack);
    let parsed = layout(&reqs);
    let term = parsed
        .terms
        .iter()
        .find(|term| term.kind_name == from)
        .expect("source term exists in fixture");
    let target = parsed
        .kinds
        .iter()
        .position(|kind| kind.name == to)
        .expect("replacement kind exists in fixture");
    map_section(pack, SectionId(*b"REQS"), |body| {
        let mut changed = body.to_vec();
        changed[term.kind_byte] = u8::try_from(target).unwrap();
        changed
    })
}

fn graph_with_terms() -> (TransportGraph, TransportEdge) {
    use super::super::gated_door;
    let mut edge = gated_door(None);
    edge.skill_req = vec![(16, 5)];
    edge.item_req = vec![(995, 1), (556, 2)];
    edge.quest_req = vec!["alice".into()];
    edge.worn_req = vec![1277, 1321];
    let mut graph = TransportGraph::default();
    graph.edges.push(edge.clone());
    (graph, edge)
}

#[test]
fn requirement_kind_registry_order_is_pack_local_and_term_order_is_retained() {
    use super::super::{encode, gated_door, tiny_collision};

    let (graph, edge) = graph_with_terms();
    let bytes = encode(&tiny_collision(), &graph, &[]).unwrap();
    let reordered = reorder_registry(&bytes);
    let (_, decoded, _) = nav_planner::pack::decode(&reordered).unwrap();
    assert_eq!(
        decoded
            .edges()
            .map(|edge| edge.to_owned())
            .collect::<Vec<_>>(),
        vec![edge]
    );

    let mut ordered = gated_door(None);
    ordered.item_req = vec![(603, 1), (602, 1)];
    let mut ordered_graph = TransportGraph::default();
    ordered_graph.edges.push(ordered.clone());
    let bytes = encode(&tiny_collision(), &ordered_graph, &[]).unwrap();
    let (_, decoded, _) = nav_planner::pack::decode(&bytes).unwrap();
    assert_eq!(decoded.edge(0).unwrap().item_req(), ordered.item_req);
}

#[test]
fn unknown_and_misshaped_requirement_kinds_fail_closed() {
    use super::super::{encode, gated_door, tiny_collision};

    let mut edge = gated_door(None);
    edge.item_req = vec![(995, 1)];
    edge.quest_req = vec!["alice".into()];
    edge.worn_req = vec![1277];
    let mut graph = TransportGraph::default();
    graph.edges.push(edge);
    let bytes = encode(&tiny_collision(), &graph, &[]).unwrap();

    let unknown = rename_kind(&bytes, "held_min", "future_kind");
    assert!(matches!(
        nav_planner::pack::decode(&unknown),
        Err(PackError::UnknownTermKind { name }) if &*name == "future_kind"
    ));

    let wrong_word_count = mutate_kind(&bytes, "held_min", |body, kind| {
        body[kind.shape_start] = 1;
    });
    let wrong_word_type = mutate_kind(&bytes, "journal_complete", |body, kind| {
        body[kind.shape_start + 1] = 0;
    });
    let wrong_list_type = mutate_kind(&bytes, "worn_any", |body, kind| {
        body[kind.shape_start + 1 + kind.word_count] = 0;
    });
    for (bad, kind_name) in [
        (wrong_word_count, "held_min"),
        (wrong_word_type, "journal_complete"),
        (wrong_list_type, "worn_any"),
    ] {
        assert!(matches!(
            nav_planner::pack::decode(&bad),
            Err(PackError::UnknownTermKind { name }) if &*name == kind_name
        ));
    }
}

#[test]
fn string_terms_resolve_through_the_section_table_and_reject_bad_indexes() {
    use super::super::{encode, gated_door, tiny_collision};

    let mut edge = gated_door(None);
    edge.quest_req = vec!["alice".into()];
    let mut graph = TransportGraph::default();
    graph.edges.push(edge);
    let bytes = encode(&tiny_collision(), &graph, &[]).unwrap();
    let (_, decoded, _) = nav_planner::pack::decode(&bytes).unwrap();
    assert_eq!(
        decoded
            .edge(0)
            .unwrap()
            .quest_req()
            .iter()
            .map(str::to_owned)
            .collect::<Vec<_>>(),
        vec!["alice"]
    );

    let parsed = layout(&reqs_body(&bytes));
    let bad_index = mutate_term_word(&bytes, "journal_complete", 0, parsed.string_count);
    assert!(matches!(
        nav_planner::pack::decode(&bad_index),
        Err(PackError::StringIndex { kind, index })
            if &*kind == "journal_complete" && index == parsed.string_count
    ));
}

#[test]
fn malformed_quest_window_words_keep_the_existing_gate_validation() {
    use super::super::{encode, gate_window, gated_door, tiny_collision};
    use nav_planner::quest_gates::QuestGates;

    let gate = gate_window("alice", "signal", Some(3), Some(3));
    let mut edge = gated_door(Some(QuestGates::new([gate]).unwrap()));
    edge.quest_req.clear();
    let mut graph = TransportGraph::default();
    graph.edges.push(edge);
    let bytes = encode(&tiny_collision(), &graph, &[]).unwrap();
    assert!(nav_planner::pack::decode(&bytes).is_ok());

    // quest_window words: quest index, signal index, bound flags, min, max.
    let empty_window = mutate_term_word(&bytes, "quest_window", 3, 4);
    assert!(matches!(
        nav_planner::pack::decode(&empty_window),
        Err(PackError::BadLength(_))
    ));
    let bad_bound_flags = mutate_term_word(&bytes, "quest_window", 2, 2);
    assert!(matches!(
        nav_planner::pack::decode(&bad_bound_flags),
        Err(PackError::BadLength(_))
    ));
}

#[test]
fn quest_window_or_complete_roundtrips_its_distinct_gate() {
    use super::super::{encode, gate_window, gated_door, tiny_collision};
    use api::selected::QuestGate;
    use nav_planner::quest_gates::QuestGates;

    let QuestGate::Window(window) = gate_window("alice", "signal", Some(2), Some(4)) else {
        unreachable!();
    };
    let gates = QuestGates::new([QuestGate::WindowOrComplete(window)]).unwrap();
    let mut edge = gated_door(None);
    edge.quest_gates = Some(gates.clone());
    let mut graph = TransportGraph::default();
    graph.edges.push(edge);

    let bytes = encode(&tiny_collision(), &graph, &[]).unwrap();
    let (_, decoded, _) = nav_planner::pack::decode(&bytes).unwrap();
    assert_eq!(decoded.edge(0).unwrap().quest_gates(), gates.gates());
}
