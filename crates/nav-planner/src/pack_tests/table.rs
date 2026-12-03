use std::io::{self, Cursor, Read, Seek, SeekFrom};

use crate::pack::{KnownSection, PackError, PackTable, SectionId, TableFault};

const HEADER_LEN: usize = 16;
const ENTRY_LEN: usize = 24;
const REQUIRED: u16 = 1;

struct Spec<'a> {
    id: [u8; 4],
    version: u16,
    flags: u16,
    body: &'a [u8],
}

fn align8(value: usize) -> usize {
    (value + 7) & !7
}

fn pack(specs: &[Spec<'_>]) -> Vec<u8> {
    let table_end = HEADER_LEN + ENTRY_LEN * specs.len();
    let mut offsets = Vec::with_capacity(specs.len());
    let mut cursor = align8(table_end);
    for (index, spec) in specs.iter().enumerate() {
        offsets.push(cursor);
        cursor += spec.body.len();
        if index + 1 != specs.len() {
            cursor = align8(cursor);
        }
    }

    let mut bytes = vec![0; cursor];
    bytes[..4].copy_from_slice(b"274V");
    bytes[4] = 21;
    bytes[8..12].copy_from_slice(&(specs.len() as u32).to_le_bytes());
    for (index, spec) in specs.iter().enumerate() {
        let entry = HEADER_LEN + index * ENTRY_LEN;
        bytes[entry..entry + 4].copy_from_slice(&spec.id);
        bytes[entry + 4..entry + 6].copy_from_slice(&spec.version.to_le_bytes());
        bytes[entry + 6..entry + 8].copy_from_slice(&spec.flags.to_le_bytes());
        bytes[entry + 8..entry + 16].copy_from_slice(&(offsets[index] as u64).to_le_bytes());
        bytes[entry + 16..entry + 24].copy_from_slice(&(spec.body.len() as u64).to_le_bytes());
        let start = offsets[index];
        bytes[start..start + spec.body.len()].copy_from_slice(spec.body);
    }
    bytes
}

fn known(id: [u8; 4], version: u16, needed: bool) -> KnownSection {
    KnownSection {
        id: SectionId(id),
        version,
        needed,
    }
}

fn section_entry_offset(entry_index: usize) -> usize {
    HEADER_LEN + entry_index * ENTRY_LEN
}

struct CountedCursor<'a> {
    inner: Cursor<&'a [u8]>,
    bytes_read: usize,
}

impl<'a> CountedCursor<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self {
            inner: Cursor::new(bytes),
            bytes_read: 0,
        }
    }
}

impl Read for CountedCursor<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let count = self.inner.read(buffer)?;
        self.bytes_read += count;
        Ok(count)
    }
}

impl Seek for CountedCursor<'_> {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        self.inner.seek(position)
    }
}

#[test]
fn pack_table_read_and_bytes_expose_the_same_section_directory() {
    let bytes = pack(&[
        Spec {
            id: *b"GEOM",
            version: 1,
            flags: REQUIRED,
            body: b"geometry",
        },
        Spec {
            id: *b"ZZZ9",
            version: 1,
            flags: 0,
            body: b"optional body",
        },
    ]);
    let from_bytes = PackTable::from_bytes(&bytes).unwrap();
    let entry = from_bytes.get(SectionId(*b"GEOM")).unwrap();
    assert_eq!(entry.version, 1);
    assert!(entry.required);
    assert_eq!(entry.offset, 64);
    assert_eq!(entry.length, 8);
    assert_eq!(from_bytes.entries().len(), 2);
    assert!(!from_bytes.get(SectionId(*b"ZZZ9")).unwrap().required);

    let mut reader = CountedCursor::new(&bytes);
    let from_reader = PackTable::read(&mut reader, bytes.len() as u64).unwrap();
    assert_eq!(from_reader.entries().len(), 2);
    assert_eq!(
        from_reader.get(SectionId(*b"GEOM")).unwrap().offset,
        entry.offset
    );
    assert_eq!(
        from_reader.get(SectionId(*b"ZZZ9")).unwrap().length,
        b"optional body".len() as u64
    );
    assert_eq!(
        reader.bytes_read, 64,
        "the table reader must leave the optional section body unread"
    );
}

#[test]
fn pack_table_checks_magic_and_container_version_before_the_table() {
    let valid = pack(&[Spec {
        id: *b"GEOM",
        version: 1,
        flags: REQUIRED,
        body: b"x",
    }]);
    let mut bad_magic = valid.clone();
    bad_magic[..4].copy_from_slice(b"XXXX");
    assert!(matches!(
        PackTable::from_bytes(&bad_magic),
        Err(PackError::BadMagic)
    ));

    for version in [19, 20, 22] {
        let mut bad_version = valid.clone();
        bad_version[4] = version;
        assert!(matches!(
            PackTable::from_bytes(&bad_version),
            Err(PackError::BadVersion(found)) if found == version
        ));
    }
}

#[test]
fn pack_table_rejects_reserved_header_bytes_and_invalid_entry_metadata() {
    let valid = pack(&[Spec {
        id: *b"GEOM",
        version: 1,
        flags: REQUIRED,
        body: b"x",
    }]);

    let mut reserved_header = valid.clone();
    reserved_header[5] = 1;
    assert!(matches!(
        PackTable::from_bytes(&reserved_header),
        Err(PackError::TableInvalid {
            reason: TableFault::Reserved
        })
    ));
    let mut reserved_count = valid.clone();
    reserved_count[12] = 1;
    assert!(matches!(
        PackTable::from_bytes(&reserved_count),
        Err(PackError::TableInvalid {
            reason: TableFault::Reserved
        })
    ));

    let mut bad_id = valid.clone();
    bad_id[HEADER_LEN] = b'-';
    assert!(matches!(
        PackTable::from_bytes(&bad_id),
        Err(PackError::TableInvalid {
            reason: TableFault::Id
        })
    ));
    let mut bad_flags = valid;
    bad_flags[section_entry_offset(0) + 6..section_entry_offset(0) + 8]
        .copy_from_slice(&2u16.to_le_bytes());
    assert!(matches!(
        PackTable::from_bytes(&bad_flags),
        Err(PackError::TableInvalid {
            reason: TableFault::Flags
        })
    ));
}

#[test]
fn pack_table_rejects_invalid_counts_duplicate_ids_and_offset_order() {
    let valid = pack(&[Spec {
        id: *b"GEOM",
        version: 1,
        flags: REQUIRED,
        body: b"x",
    }]);
    let mut zero_count = valid.clone();
    zero_count[8..12].copy_from_slice(&0u32.to_le_bytes());
    assert!(matches!(
        PackTable::from_bytes(&zero_count),
        Err(PackError::TableInvalid {
            reason: TableFault::Count
        })
    ));
    let mut too_many = valid;
    too_many[8..12].copy_from_slice(&65u32.to_le_bytes());
    assert!(matches!(
        PackTable::from_bytes(&too_many),
        Err(PackError::TableInvalid {
            reason: TableFault::Count
        })
    ));

    let duplicate = pack(&[
        Spec {
            id: *b"GEOM",
            version: 1,
            flags: REQUIRED,
            body: b"a",
        },
        Spec {
            id: *b"GEOM",
            version: 1,
            flags: REQUIRED,
            body: b"b",
        },
    ]);
    assert!(matches!(
        PackTable::from_bytes(&duplicate),
        Err(PackError::TableInvalid {
            reason: TableFault::DuplicateId
        })
    ));

    let mut descending = pack(&[
        Spec {
            id: *b"GEOM",
            version: 1,
            flags: REQUIRED,
            body: b"a",
        },
        Spec {
            id: *b"WILD",
            version: 1,
            flags: REQUIRED,
            body: b"b",
        },
    ]);
    let first = section_entry_offset(0) + 8;
    let second = section_entry_offset(1) + 8;
    let first_offset: [u8; 8] = descending[first..first + 8].try_into().unwrap();
    let second_offset: [u8; 8] = descending[second..second + 8].try_into().unwrap();
    descending[first..first + 8].copy_from_slice(&second_offset);
    descending[second..second + 8].copy_from_slice(&first_offset);
    assert!(matches!(
        PackTable::from_bytes(&descending),
        Err(PackError::TableInvalid {
            reason: TableFault::Order
        })
    ));
}

#[test]
fn pack_table_rejects_misalignment_padding_and_file_length() {
    let mut misaligned = pack(&[
        Spec {
            id: *b"GEOM",
            version: 1,
            flags: REQUIRED,
            body: b"a",
        },
        Spec {
            id: *b"WILD",
            version: 1,
            flags: REQUIRED,
            body: b"b",
        },
    ]);
    let second_offset = section_entry_offset(1) + 8;
    misaligned[second_offset..second_offset + 8].copy_from_slice(&73u64.to_le_bytes());
    assert!(matches!(
        PackTable::from_bytes(&misaligned),
        Err(PackError::TableInvalid {
            reason: TableFault::Misaligned
        })
    ));

    let mut nonzero_padding = pack(&[
        Spec {
            id: *b"GEOM",
            version: 1,
            flags: REQUIRED,
            body: b"a",
        },
        Spec {
            id: *b"WILD",
            version: 1,
            flags: REQUIRED,
            body: b"b",
        },
    ]);
    let first_offset = u64::from_le_bytes(
        nonzero_padding[section_entry_offset(0) + 8..section_entry_offset(0) + 16]
            .try_into()
            .unwrap(),
    ) as usize;
    nonzero_padding[first_offset + 1] = 1;
    assert!(matches!(
        PackTable::from_bytes(&nonzero_padding),
        Err(PackError::TableInvalid {
            reason: TableFault::Padding
        })
    ));

    let valid = pack(&[Spec {
        id: *b"GEOM",
        version: 1,
        flags: REQUIRED,
        body: b"geometry",
    }]);

    let truncated_table = valid[..HEADER_LEN + ENTRY_LEN - 1].to_vec();
    assert!(matches!(
        PackTable::from_bytes(&truncated_table),
        Err(PackError::TableInvalid {
            reason: TableFault::FileLength
        })
    ));
    let mut short = valid.clone();
    short.pop();
    assert!(matches!(
        PackTable::from_bytes(&short),
        Err(PackError::TableInvalid {
            reason: TableFault::FileLength
        })
    ));
    let mut long = valid;
    long.push(0);
    assert!(matches!(
        PackTable::from_bytes(&long),
        Err(PackError::TableInvalid {
            reason: TableFault::FileLength
        })
    ));
}

#[test]
fn pack_table_check_obeys_known_versions_required_sections_and_optional_absence() {
    let table = PackTable::from_bytes(&pack(&[Spec {
        id: *b"GEOM",
        version: 1,
        flags: REQUIRED,
        body: b"geometry",
    }]))
    .unwrap();

    assert!(matches!(
        table.check(&[
            known(*b"GEOM", 1, true),
            known(*b"WILD", 1, true),
            known(*b"THRT", 1, true),
        ]),
        Err(PackError::MissingSection { id }) if id == SectionId(*b"WILD")
    ));

    let optional_absent = PackTable::from_bytes(&pack(&[Spec {
        id: *b"GEOM",
        version: 1,
        flags: REQUIRED,
        body: b"geometry",
    }]))
    .unwrap();
    optional_absent
        .check(&[known(*b"GEOM", 1, true), known(*b"LITE", 1, false)])
        .unwrap();

    let optional_present = PackTable::from_bytes(&pack(&[Spec {
        id: *b"LITE",
        version: 1,
        flags: 0,
        body: b"optional",
    }]))
    .unwrap();
    optional_present
        .check(&[known(*b"LITE", 1, false)])
        .unwrap();
    assert!(optional_absent.get(SectionId(*b"LITE")).is_none());

    let wrong_required_version = PackTable::from_bytes(&pack(&[Spec {
        id: *b"ZONE",
        version: 2,
        flags: REQUIRED,
        body: b"zone",
    }]))
    .unwrap();
    assert!(matches!(
        wrong_required_version.check(&[known(*b"ZONE", 1, true)]),
        Err(PackError::SectionVersion {
            id,
            found: 2,
            expected: 1
        }) if id == SectionId(*b"ZONE")
    ));

    let wrong_optional_version = PackTable::from_bytes(&pack(&[Spec {
        id: *b"LITE",
        version: 2,
        flags: 0,
        body: b"optional",
    }]))
    .unwrap();
    assert!(matches!(
        wrong_optional_version.check(&[known(*b"LITE", 1, false)]),
        Err(PackError::SectionVersion {
            id,
            found: 2,
            expected: 1
        }) if id == SectionId(*b"LITE")
    ));
}

#[test]
fn pack_table_check_refuses_unknown_required_and_skips_unknown_optional_entries() {
    let unknown_required = PackTable::from_bytes(&pack(&[Spec {
        id: *b"ZZZ9",
        version: 1,
        flags: REQUIRED,
        body: b"required",
    }]))
    .unwrap();
    assert!(matches!(
        unknown_required.check(&[]),
        Err(PackError::UnknownRequiredSection { id }) if id == SectionId(*b"ZZZ9")
    ));

    let unknown_optional = PackTable::from_bytes(&pack(&[Spec {
        id: *b"ZZZ9",
        version: 1,
        flags: 0,
        body: b"ignored",
    }]))
    .unwrap();
    unknown_optional.check(&[]).unwrap();
}

#[test]
fn pack_table_check_orders_entry_errors_before_missing_needed_sections() {
    let version_then_required = PackTable::from_bytes(&pack(&[
        Spec {
            id: *b"GEOM",
            version: 2,
            flags: REQUIRED,
            body: b"geometry",
        },
        Spec {
            id: *b"ZZZ9",
            version: 1,
            flags: REQUIRED,
            body: b"unknown",
        },
    ]))
    .unwrap();
    assert!(matches!(
        version_then_required.check(&[known(*b"GEOM", 1, true)]),
        Err(PackError::SectionVersion { id, .. }) if id == SectionId(*b"GEOM")
    ));

    let required_then_version = PackTable::from_bytes(&pack(&[
        Spec {
            id: *b"ZZZ9",
            version: 1,
            flags: REQUIRED,
            body: b"unknown",
        },
        Spec {
            id: *b"GEOM",
            version: 2,
            flags: REQUIRED,
            body: b"geometry",
        },
    ]))
    .unwrap();
    assert!(matches!(
        required_then_version.check(&[known(*b"GEOM", 1, true), known(*b"WILD", 1, true)]),
        Err(PackError::UnknownRequiredSection { id }) if id == SectionId(*b"ZZZ9")
    ));
}
