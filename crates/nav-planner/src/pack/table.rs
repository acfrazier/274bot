use std::fmt;
use std::io::{self, Cursor, Read, Seek, SeekFrom};

use sha2::{Digest, Sha256};

use super::{map_stream_error, PackError, MAGIC, VERSION};

pub const HEADER_BYTES: usize = 16;
pub const ENTRY_BYTES: usize = 24;
pub const MAX_SECTIONS: usize = 64;
pub const REQUIRED: u16 = 1;

/// A four-byte section name. The table limits each byte to A–Z or 0–9.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SectionId(pub [u8; 4]);

impl fmt::Display for SectionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0.escape_ascii())
    }
}

impl SectionId {
    pub const GEOM: Self = Self(*b"GEOM");
    pub const WALK: Self = Self(*b"WALK");
    pub const BLKD: Self = Self(*b"BLKD");
    pub const REQS: Self = Self(*b"REQS");
    pub const EDGE: Self = Self(*b"EDGE");
    pub const BANK: Self = Self(*b"BANK");
    pub const WILD: Self = Self(*b"WILD");
    pub const ZONE: Self = Self(*b"ZONE");
    pub const THRT: Self = Self(*b"THRT");
    pub const MWAY: Self = Self(*b"MWAY");
    pub const RLAB: Self = Self(*b"RLAB");
    pub const RGRA: Self = Self(*b"RGRA");
    pub const RPLC: Self = Self(*b"RPLC");
    pub const RSTD: Self = Self(*b"RSTD");
    pub const STAT: Self = Self(*b"STAT");
    pub const ACTS: Self = Self(*b"ACTS");
    pub const REAC: Self = Self(*b"REAC");
    pub const LITE: Self = Self(*b"LITE");
    pub const POIS: Self = Self(*b"POIS");
}

/// The header and the validated table, without any section bodies.
#[derive(Debug)]
pub struct PackTable {
    entries: Box<[SectionEntry]>,
    file_len: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SectionEntry {
    pub id: SectionId,
    pub version: u16,
    pub required: bool,
    pub offset: u64,
    pub length: u64,
}

impl SectionEntry {
    /// Borrow this section body from a seekable input, limited to its length.
    pub fn reader<'a, R: Read + Seek>(
        &self,
        input: &'a mut R,
    ) -> io::Result<std::io::Take<&'a mut R>> {
        input.seek(SeekFrom::Start(self.offset))?;
        Ok(input.take(self.length))
    }

    /// Hash this body on demand. The table and runtime loader store no digest.
    pub fn sha256(&self, reader: &mut (impl Read + Seek)) -> Result<[u8; 32], PackError> {
        let mut body = self.reader(reader).map_err(PackError::Io)?;
        let mut hasher = Sha256::new();
        let copied = io::copy(&mut body, &mut hasher).map_err(PackError::Io)?;
        if copied != self.length {
            return Err(PackError::SectionLength { id: self.id });
        }
        Ok(hasher.finalize().into())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KnownSection {
    pub id: SectionId,
    pub version: u16,
    pub needed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TableFault {
    DuplicateId,
    Order,
    Misaligned,
    Padding,
    FileLength,
    Count,
    Id,
    Flags,
    Reserved,
}

/// Reader requirements and canonical writer order. Optional section support
/// is declared separately when a reader implements that section.
pub const REQUIRED_SECTIONS: [KnownSection; 14] = {
    use SectionId as Id;
    let ids = [
        Id::GEOM,
        Id::WALK,
        Id::BLKD,
        Id::REQS,
        Id::EDGE,
        Id::BANK,
        Id::WILD,
        Id::ZONE,
        Id::THRT,
        Id::MWAY,
        Id::RLAB,
        Id::RGRA,
        Id::RPLC,
        Id::RSTD,
    ];
    let mut sections = [KnownSection {
        id: Id::GEOM,
        version: 1,
        needed: true,
    }; 14];
    let mut i = 0;
    while i < sections.len() {
        sections[i].id = ids[i];
        i += 1;
    }
    sections
};

/// Optional sections understood by this reader. Absence is supported by older
/// packs. Present `STAT` and `ACTS` entries are marked REQUIRED by the writer;
/// `REAC`, `LITE`, and `POIS` remain optional.
pub const OPTIONAL_SECTIONS: [KnownSection; 5] = [
    KnownSection {
        id: SectionId::STAT,
        version: 1,
        needed: false,
    },
    KnownSection {
        id: SectionId::ACTS,
        version: 1,
        needed: false,
    },
    KnownSection {
        id: SectionId::REAC,
        version: 1,
        needed: false,
    },
    KnownSection {
        id: SectionId::LITE,
        version: 1,
        needed: false,
    },
    KnownSection {
        id: SectionId::POIS,
        version: 1,
        needed: false,
    },
];

/// Full reader vocabulary: mandatory sections plus optional state/sidecar sections.
pub const KNOWN_SECTIONS: [KnownSection; 19] = {
    let mut sections = [KnownSection {
        id: SectionId::GEOM,
        version: 1,
        needed: true,
    }; 19];
    let mut i = 0;
    while i < REQUIRED_SECTIONS.len() {
        sections[i] = REQUIRED_SECTIONS[i];
        i += 1;
    }
    while i < sections.len() {
        sections[i] = OPTIONAL_SECTIONS[i - REQUIRED_SECTIONS.len()];
        i += 1;
    }
    sections
};

impl PackTable {
    /// Validate the header, table and inter-section padding. A section body
    /// does not participate in these checks and is never read here.
    pub fn read<R: Read + Seek>(reader: &mut R, file_len: u64) -> Result<Self, PackError> {
        if file_len < MAGIC.len() as u64 {
            return Err(PackError::Truncated);
        }
        reader.rewind().map_err(PackError::Io)?;
        let mut magic = [0; 4];
        reader.read_exact(&mut magic).map_err(map_stream_error)?;
        if &magic != MAGIC {
            return Err(PackError::BadMagic);
        }
        Self::read_after_magic(reader, file_len)
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, PackError> {
        Self::read(&mut Cursor::new(bytes), bytes.len() as u64)
    }

    pub(super) fn read_after_magic<R: Read + Seek>(
        reader: &mut R,
        file_len: u64,
    ) -> Result<Self, PackError> {
        if file_len <= MAGIC.len() as u64 {
            return Err(PackError::Truncated);
        }
        let [version] = read_array(reader)?;
        if version != VERSION {
            return Err(PackError::BadVersion(version));
        }
        if file_len < HEADER_BYTES as u64 {
            return Err(table_fault(TableFault::FileLength));
        }
        let count = read_table_count(reader)?;
        let table_end = (HEADER_BYTES + ENTRY_BYTES * count) as u64;
        if table_end > file_len {
            return Err(table_fault(TableFault::FileLength));
        }
        let mut entries: Vec<SectionEntry> = Vec::with_capacity(count);
        for _ in 0..count {
            entries.push(read_entry(reader, &entries)?);
        }
        check_entry_order(&entries, table_end)?;
        check_padding(reader, &entries, table_end, file_len)?;
        Ok(Self {
            entries: entries.into_boxed_slice(),
            file_len,
        })
    }
    /// Check supported versions and unknown REQUIRED sections in file order,
    /// followed by missing sections in the reader's declared order.
    pub fn check(&self, known: &[KnownSection]) -> Result<(), PackError> {
        for entry in self.entries() {
            match known.iter().find(|section| section.id == entry.id) {
                Some(section) if section.version != entry.version => {
                    return Err(PackError::SectionVersion {
                        id: entry.id,
                        found: entry.version,
                        expected: section.version,
                    });
                }
                None if entry.required => {
                    return Err(PackError::UnknownRequiredSection { id: entry.id });
                }
                _ => {}
            }
        }
        for section in known {
            if section.needed && self.get(section.id).is_none() {
                return Err(PackError::MissingSection { id: section.id });
            }
        }
        Ok(())
    }

    pub fn entries(&self) -> &[SectionEntry] {
        &self.entries
    }

    pub fn get(&self, id: SectionId) -> Option<&SectionEntry> {
        self.entries.iter().find(|entry| entry.id == id)
    }

    pub fn file_len(&self) -> u64 {
        self.file_len
    }
}

fn table_fault(reason: TableFault) -> PackError {
    PackError::TableInvalid { reason }
}

fn read_table_count<R: Read>(reader: &mut R) -> Result<usize, PackError> {
    let reserved: [u8; 3] = read_table_bytes(reader)?;
    let count = u32::from_le_bytes(read_table_bytes(reader)?) as usize;
    let reserved_tail: [u8; 4] = read_table_bytes(reader)?;
    if reserved != [0; 3] || reserved_tail != [0; 4] {
        return Err(table_fault(TableFault::Reserved));
    }
    if !(1..=MAX_SECTIONS).contains(&count) {
        return Err(table_fault(TableFault::Count));
    }
    Ok(count)
}

fn read_entry<R: Read>(
    reader: &mut R,
    entries: &[SectionEntry],
) -> Result<SectionEntry, PackError> {
    let id = SectionId(read_table_bytes(reader)?);
    let version = u16::from_le_bytes(read_table_bytes(reader)?);
    let flags = u16::from_le_bytes(read_table_bytes(reader)?);
    let offset = u64::from_le_bytes(read_table_bytes(reader)?);
    let length = u64::from_le_bytes(read_table_bytes(reader)?);
    if !id
        .0
        .iter()
        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
    {
        return Err(table_fault(TableFault::Id));
    }
    if flags & !REQUIRED != 0 {
        return Err(table_fault(TableFault::Flags));
    }
    if entries.iter().any(|entry| entry.id == id) {
        return Err(table_fault(TableFault::DuplicateId));
    }
    Ok(SectionEntry {
        id,
        version,
        required: flags & REQUIRED != 0,
        offset,
        length,
    })
}

fn check_entry_order(entries: &[SectionEntry], table_end: u64) -> Result<(), PackError> {
    let mut end = table_end;
    for entry in entries {
        if !entry.offset.is_multiple_of(8) {
            return Err(table_fault(TableFault::Misaligned));
        }
        let next = end
            .checked_next_multiple_of(8)
            .ok_or_else(|| table_fault(TableFault::FileLength))?;
        if entry.offset != next {
            return Err(table_fault(TableFault::Order));
        }
        end = entry
            .offset
            .checked_add(entry.length)
            .ok_or_else(|| table_fault(TableFault::FileLength))?;
    }
    Ok(())
}

fn check_padding<R: Read + Seek>(
    reader: &mut R,
    entries: &[SectionEntry],
    table_end: u64,
    file_len: u64,
) -> Result<(), PackError> {
    // Check padding in file order. If it falls past EOF, the length check
    // is the first applicable error, not a nonzero-padding error.
    let mut end = table_end;
    for entry in entries {
        if entry.offset > end && entry.offset <= file_len {
            let mut padding = [0; 7];
            let padding = &mut padding[..(entry.offset - end) as usize];
            reader.seek(SeekFrom::Start(end)).map_err(PackError::Io)?;
            reader.read_exact(padding).map_err(table_stream_error)?;
            if padding.iter().any(|&byte| byte != 0) {
                return Err(table_fault(TableFault::Padding));
            }
        }
        // Every sum was checked above before reading padding.
        end = entry.offset + entry.length;
    }
    if end != file_len {
        return Err(table_fault(TableFault::FileLength));
    }
    Ok(())
}

fn read_array<R: Read, const N: usize>(reader: &mut R) -> Result<[u8; N], PackError> {
    let mut bytes = [0; N];
    reader.read_exact(&mut bytes).map_err(map_stream_error)?;
    Ok(bytes)
}

fn table_stream_error(error: std::io::Error) -> PackError {
    if error.kind() == std::io::ErrorKind::UnexpectedEof {
        PackError::TableInvalid {
            reason: TableFault::FileLength,
        }
    } else {
        PackError::Io(error)
    }
}

fn read_table_bytes<R: Read, const N: usize>(reader: &mut R) -> Result<[u8; N], PackError> {
    let mut bytes = [0; N];
    reader.read_exact(&mut bytes).map_err(table_stream_error)?;
    Ok(bytes)
}
