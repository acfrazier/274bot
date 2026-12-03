use std::io::{self, Cursor, Read, Seek, SeekFrom};
use std::ops::Range;

use nav_planner::pack::{PackError, PackTable, SectionId};
use nav_planner::transport::TransportGraph;
use nav_planner::world::NavWorld;

#[derive(Clone)]
pub(super) struct OwnedSection {
    pub(super) id: SectionId,
    pub(super) version: u16,
    pub(super) required: bool,
    pub(super) body: Vec<u8>,
}

fn align8(value: usize) -> usize {
    (value + 7) & !7
}

pub(super) fn sections(bytes: &[u8]) -> Vec<OwnedSection> {
    let table = PackTable::from_bytes(bytes).expect("valid fixture pack");
    table
        .entries()
        .iter()
        .map(|entry| {
            let start = usize::try_from(entry.offset).expect("section offset fits usize");
            let length = usize::try_from(entry.length).expect("section length fits usize");
            OwnedSection {
                id: entry.id,
                version: entry.version,
                required: entry.required,
                body: bytes[start..start + length].to_vec(),
            }
        })
        .collect()
}

pub(super) fn rebuild(sections: &[OwnedSection]) -> Vec<u8> {
    let table_end = 16 + 24 * sections.len();
    let mut offsets = Vec::with_capacity(sections.len());
    let mut cursor = align8(table_end);
    for (index, section) in sections.iter().enumerate() {
        offsets.push(cursor);
        cursor += section.body.len();
        if index + 1 != sections.len() {
            cursor = align8(cursor);
        }
    }

    let mut bytes = vec![0; cursor];
    bytes[..4].copy_from_slice(b"274V");
    bytes[4] = 21;
    bytes[8..12].copy_from_slice(&(sections.len() as u32).to_le_bytes());
    for (index, section) in sections.iter().enumerate() {
        let entry = 16 + index * 24;
        bytes[entry..entry + 4].copy_from_slice(&section.id.0);
        bytes[entry + 4..entry + 6].copy_from_slice(&section.version.to_le_bytes());
        let flags = if section.required { 1u16 } else { 0 };
        bytes[entry + 6..entry + 8].copy_from_slice(&flags.to_le_bytes());
        bytes[entry + 8..entry + 16].copy_from_slice(&(offsets[index] as u64).to_le_bytes());
        bytes[entry + 16..entry + 24].copy_from_slice(&(section.body.len() as u64).to_le_bytes());
        let start = offsets[index];
        bytes[start..start + section.body.len()].copy_from_slice(&section.body);
    }
    bytes
}

pub(in super::super) fn replace_section(bytes: &[u8], id: SectionId, body: Vec<u8>) -> Vec<u8> {
    map_section(bytes, id, |_| body)
}

pub(super) fn map_section(
    bytes: &[u8],
    id: SectionId,
    transform: impl FnOnce(&[u8]) -> Vec<u8>,
) -> Vec<u8> {
    let mut sections = sections(bytes);
    let section = sections
        .iter_mut()
        .find(|section| section.id == id)
        .expect("section exists in fixture");
    section.body = transform(&section.body);
    rebuild(&sections)
}

pub(super) fn remove_section(bytes: &[u8], id: SectionId) -> Vec<u8> {
    let mut sections = sections(bytes);
    sections.retain(|section| section.id != id);
    rebuild(&sections)
}

pub(super) fn append_section(
    bytes: &[u8],
    id: SectionId,
    version: u16,
    required: bool,
    body: Vec<u8>,
) -> Vec<u8> {
    let mut sections = sections(bytes);
    sections.push(OwnedSection {
        id,
        version,
        required,
        body,
    });
    rebuild(&sections)
}

pub(super) fn body_range(bytes: &[u8], id: SectionId) -> Range<usize> {
    let table = PackTable::from_bytes(bytes).expect("valid fixture pack");
    let entry = table.get(id).expect("section exists in fixture");
    let start = usize::try_from(entry.offset).expect("section offset fits usize");
    let end = start + usize::try_from(entry.length).expect("section length fits usize");
    start..end
}

fn assert_no_section_bodies_read(reader: &ReadWatch<'_>, bytes: &[u8]) {
    let table = PackTable::from_bytes(bytes).expect("valid fixture pack");
    for entry in table.entries() {
        let start = usize::try_from(entry.offset).expect("section offset fits usize");
        let end = start + usize::try_from(entry.length).expect("section length fits usize");
        assert_eq!(
            reader.read_bytes_in(start..end),
            0,
            "table preflight read section {:?}",
            entry.id
        );
    }
}

pub(super) struct ReadWatch<'a> {
    inner: Cursor<&'a [u8]>,
    reads: Vec<Range<usize>>,
}

impl<'a> ReadWatch<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self {
            inner: Cursor::new(bytes),
            reads: Vec::new(),
        }
    }

    fn read_bytes_in(&self, target: Range<usize>) -> usize {
        self.reads
            .iter()
            .map(|read| read.start.max(target.start)..read.end.min(target.end))
            .map(|intersection| intersection.end.saturating_sub(intersection.start))
            .sum()
    }
}

impl Read for ReadWatch<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let start = self.inner.position() as usize;
        let count = self.inner.read(buffer)?;
        if count != 0 {
            self.reads.push(start..start + count);
        }
        Ok(count)
    }
}

impl Seek for ReadWatch<'_> {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        self.inner.seek(position)
    }
}

#[test]
fn required_sections_are_checked_before_any_section_body() {
    use super::super::{encode, gated_door, tiny_collision};
    use nav_planner::pack::SectionId;

    let base = encode(&tiny_collision(), &TransportGraph::default(), &[]).unwrap();
    for id in [SectionId(*b"WILD"), SectionId(*b"THRT")] {
        let missing = remove_section(&base, id);
        let mut reader = ReadWatch::new(&missing);
        let result = NavWorld::from_reader(&mut reader, missing.len());
        assert!(matches!(
            result,
            Err(PackError::MissingSection { id: missing_id }) if missing_id == id
        ));
        assert_no_section_bodies_read(&reader, &missing);
    }

    let mut wrong_zone_version = sections(&base);
    wrong_zone_version
        .iter_mut()
        .find(|section| section.id == SectionId(*b"ZONE"))
        .unwrap()
        .version = 2;
    let wrong_zone_version = rebuild(&wrong_zone_version);
    let mut reader = ReadWatch::new(&wrong_zone_version);
    let result = NavWorld::from_reader(&mut reader, wrong_zone_version.len());
    assert!(matches!(
        result,
        Err(PackError::SectionVersion { id, found: 2, expected: 1 })
            if id == SectionId(*b"ZONE")
    ));
    assert_no_section_bodies_read(&reader, &wrong_zone_version);

    let mut edge = gated_door(None);
    edge.item_req.push((975, 1));
    let mut graph = TransportGraph::default();
    graph.edges.push(edge);
    let with_term = encode(&tiny_collision(), &graph, &[]).unwrap();
    let unknown_term = super::requirements::rename_kind(&with_term, "held_min", "future_kind");
    let unknown_required =
        append_section(&unknown_term, SectionId(*b"ZZZ9"), 1, true, vec![0xA5; 32]);
    let mut reader = ReadWatch::new(&unknown_required);
    let result = NavWorld::from_reader(&mut reader, unknown_required.len());
    assert!(matches!(
        result,
        Err(PackError::UnknownRequiredSection { id }) if id == SectionId(*b"ZZZ9")
    ));
    assert_no_section_bodies_read(&reader, &unknown_required);
    assert!(matches!(
        NavWorld::from_bytes(&unknown_term),
        Err(PackError::UnknownTermKind { name }) if &*name == "future_kind"
    ));

    let unknown_optional = append_section(&base, SectionId(*b"ZZZ9"), 1, false, vec![0xD7; 4096]);
    let expected = NavWorld::from_bytes(&base).unwrap();
    let actual = NavWorld::from_bytes(&unknown_optional).unwrap();
    assert_eq!(actual.collision.origin, expected.collision.origin);
    assert_eq!(actual.collision.width, expected.collision.width);
    assert_eq!(actual.collision.height, expected.collision.height);
    assert_eq!(actual.collision.walk, expected.collision.walk);
    assert_eq!(actual.collision.blocked, expected.collision.blocked);
    assert_eq!(actual.collision.flags, expected.collision.flags);
    assert_eq!(actual.graph.edges, expected.graph.edges);
    assert_eq!(actual.graph.teleports, expected.graph.teleports);
    assert_eq!(actual.graph.at, expected.graph.at);
    assert_eq!(actual.graph.approaches, expected.graph.approaches);
    assert_eq!(actual.graph.wilderness, expected.graph.wilderness);
    assert_eq!(actual.graph.zones, expected.graph.zones);
    assert_eq!(actual.graph.multiway, expected.graph.multiway);
    assert_eq!(actual.banks(), expected.banks());
    assert_eq!(
        nav_planner::pack::encode_atlas_sections(actual.reachability()).unwrap(),
        nav_planner::pack::encode_atlas_sections(expected.reachability()).unwrap()
    );

    let unread = body_range(&unknown_optional, SectionId(*b"ZZZ9"));
    let mut reader = ReadWatch::new(&unknown_optional);
    let _world = NavWorld::from_reader(&mut reader, unknown_optional.len()).unwrap();
    assert_eq!(
        reader.read_bytes_in(unread),
        0,
        "unknown optional body must be skipped"
    );
}

#[test]
fn section_decoders_must_consume_exactly_their_declared_length() {
    use super::super::{encode, tiny_collision};
    use nav_planner::pack::SectionId;

    let bytes = encode(&tiny_collision(), &TransportGraph::default(), &[]).unwrap();
    let geom = SectionId(*b"GEOM");
    let original = sections(&bytes)
        .into_iter()
        .find(|section| section.id == geom)
        .unwrap()
        .body;

    let too_short = replace_section(&bytes, geom, original[..original.len() - 1].to_vec());
    assert!(matches!(
        NavWorld::from_bytes(&too_short),
        Err(PackError::SectionLength { id }) if id == geom
    ));

    let mut too_long_body = original;
    too_long_body.push(0);
    let too_long = replace_section(&bytes, geom, too_long_body);
    assert!(matches!(
        NavWorld::from_bytes(&too_long),
        Err(PackError::SectionLength { id }) if id == geom
    ));
}
