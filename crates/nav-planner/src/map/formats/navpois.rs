//! navpois wire framing: `ServicePois` documents wrapped in a fixed binary header.

use super::{encode_json, validate_records, Coverage, MAX_JSON_BYTES, MAX_POIS};
use crate::map::poi::{EntityKind, PoiRecord, SourceSpace};
use crate::map::{json, version, MapError, Rows};
use serde::{Deserialize, Serialize};

pub const NAVPOIS_MAGIC: &[u8; 4] = b"274P";
pub const NAVPOIS_VERSION: u16 = 2;
pub const NAVPOIS_HEADER_BYTES: usize = 13;

/// Data-only service supplement. Binary framing deliberately wraps the same
/// typed POI JSON records, not Rust enum discriminants or imagery.
/// Wire: "274P" (4), version:u8 (1), JSON bytes:u32le (4), count:u32le (4),
/// UTF-8 ServicePois JSON. No trailing data.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServicePois {
    pub schema: u16,
    pub coverage: Coverage,
    pub records: Rows<PoiRecord, MAX_POIS>,
}
impl ServicePois {
    pub fn validate(&self) -> Result<(), MapError> {
        version("navpois", self.schema, NAVPOIS_VERSION)?;
        validate_records(self.records.as_slice())?;
        for record in self.records.as_slice() {
            match record.key.entity {
                EntityKind::Npc | EntityKind::Label
                    if matches!(record.key.source, SourceSpace::ServerGame { .. }) => {}
                EntityKind::Loc
                    if matches!(record.key.source, SourceSpace::ClientVisual { .. }) => {}
                _ => return Err(MapError::Invalid("service source space")),
            }
        }
        Ok(())
    }
    pub fn encode_navpois(&self) -> Result<Vec<u8>, MapError> {
        self.validate()?;
        let body = encode_json(self)?;
        let mut out = Vec::with_capacity(NAVPOIS_HEADER_BYTES + body.len());
        out.extend_from_slice(NAVPOIS_MAGIC);
        out.push(NAVPOIS_VERSION as u8);
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(&(self.records.as_slice().len() as u32).to_le_bytes());
        out.extend_from_slice(&body);
        Ok(out)
    }
    pub fn decode_navpois(bytes: &[u8]) -> Result<Self, MapError> {
        let (length, count) = navpois_header(bytes)?;
        if bytes.len() != NAVPOIS_HEADER_BYTES + length {
            return Err(MapError::Invalid("navpois length"));
        }
        let document: Self = json(&bytes[NAVPOIS_HEADER_BYTES..], MAX_JSON_BYTES)?;
        document.validate()?;
        if document.records.as_slice().len() != count {
            return Err(MapError::Invalid("navpois count"));
        }
        Ok(document)
    }
}

fn navpois_header(bytes: &[u8]) -> Result<(usize, usize), MapError> {
    if bytes.len() < NAVPOIS_HEADER_BYTES {
        return Err(MapError::Truncated);
    }
    if &bytes[..4] != NAVPOIS_MAGIC {
        return Err(MapError::Invalid("navpois magic"));
    }
    version("navpois", u16::from(bytes[4]), NAVPOIS_VERSION)?;
    let length = u32::from_le_bytes(
        bytes[5..9]
            .try_into()
            .expect("navpois header length was checked"),
    ) as usize;
    let count = u32::from_le_bytes(
        bytes[9..13]
            .try_into()
            .expect("navpois header length was checked"),
    ) as usize;
    if length > MAX_JSON_BYTES || count > MAX_POIS {
        return Err(MapError::Limit("navpois header"));
    }
    Ok((length, count))
}
