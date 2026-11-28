//! Cache-family selection for map imagery. Legacy decoders remain unchanged.

use super::client_cache::{self, FloorDefinition, RasterLocDefinition};
use super::poi::Footprint;
use super::MapError;
use client::config::config_377::{DecodeError377, FloType377, LocType377, NpcType377, Reader377};
use client::config::{LocType, NpcType};
use client::io::JagFile;
use std::panic::{catch_unwind, AssertUnwindSafe};

pub(super) fn validate(revision: u16) -> Result<(), MapError> {
    match revision {
        274 | 289 | 377 => Ok(()),
        _ => Err(MapError::Invalid("revision")),
    }
}

#[derive(Debug, Clone)]
pub(super) struct CatalogueLocDefinition {
    pub(super) name: String,
    pub(super) operations: [Option<String>; 5],
    pub(super) width: u8,
    pub(super) length: u8,
    pub(super) active: bool,
    pub(super) mapfunction: Option<u16>,
}

impl CatalogueLocDefinition {
    pub(super) fn footprint(&self, rotation: u8) -> Result<Footprint, MapError> {
        Footprint {
            width: self.width,
            length: self.length,
        }
        .rotated(rotation)
    }
}

#[derive(Debug, Clone)]
pub(super) struct CatalogueNpcDefinition {
    pub(super) name: String,
    pub(super) operations: [Option<String>; 5],
}

pub(super) const CATALOGUE_DECODED_DEFINITION_ROW_BYTES: usize =
    if std::mem::size_of::<LocType>() > std::mem::size_of::<NpcType>() {
        std::mem::size_of::<LocType>()
    } else {
        std::mem::size_of::<NpcType>()
    };

struct Indexed377Config {
    data_file: &'static str,
    index_file: &'static str,
    missing_data_error: &'static str,
    missing_index_error: &'static str,
    count_error: &'static str,
    empty_error: Option<&'static str>,
}

fn decode_indexed_377<T>(
    jag: &JagFile,
    config: Indexed377Config,
    mut decode: impl FnMut(&[u8], usize) -> Result<T, MapError>,
) -> Result<Vec<T>, MapError> {
    let Indexed377Config {
        data_file,
        index_file,
        missing_data_error,
        missing_index_error,
        count_error,
        empty_error,
    } = config;
    let data = jag
        .read(data_file)
        .ok_or(MapError::Invalid(missing_data_error))?;
    let index = jag
        .read(index_file)
        .ok_or(MapError::Invalid(missing_index_error))?;
    let mut records = Reader377::new(&data, data_file, 0);
    let mut index = Reader377::new(&index, index_file, 0);
    let count = index.g2().map_err(decode_error)? as usize;
    if records.g2().map_err(decode_error)? as usize != count {
        return Err(MapError::Invalid(count_error));
    }
    if count == 0 {
        if let Some(error) = empty_error {
            return Err(MapError::Invalid(error));
        }
    }
    let mut decoded = Vec::with_capacity(count);
    for id in 0..count {
        records.record = id;
        index.record = id;
        let size = index.g2().map_err(decode_error)? as usize;
        let bytes = records.take(size).map_err(decode_error)?;
        decoded.push(decode(bytes, id)?);
    }
    index.finish().map_err(decode_error)?;
    records.finish().map_err(decode_error)?;
    Ok(decoded)
}

pub(super) fn load_raster_locs(
    revision: u16,
    jag: &JagFile,
) -> Result<Vec<RasterLocDefinition>, MapError> {
    match revision {
        274 | 289 => client_cache::load_raster_locs(jag),
        377 => decode_indexed_377(
            jag,
            Indexed377Config {
                data_file: "loc.dat",
                index_file: "loc.idx",
                missing_data_error: "missing loc.dat",
                missing_index_error: "missing loc.idx",
                count_error: "location count",
                empty_error: Some("missing location definitions"),
            },
            |bytes, id| {
                let loc = LocType377::decode(&mut Reader377::new(bytes, "loc.dat", id))
                    .map_err(decode_error)?;
                let width =
                    u8::try_from(loc.width).map_err(|_| MapError::Invalid("location width"))?;
                let length =
                    u8::try_from(loc.length).map_err(|_| MapError::Invalid("location length"))?;
                Footprint { width, length }.validate()?;
                let mapscene = match loc.mapscene {
                    -1 => None,
                    value => {
                        Some(u16::try_from(value).map_err(|_| MapError::Invalid("mapscene id"))?)
                    }
                };
                Ok(RasterLocDefinition {
                    width,
                    length,
                    active: loc.active,
                    mapscene,
                })
            },
        ),
        _ => Err(MapError::Invalid("revision")),
    }
}

pub(super) fn load_catalogue_locs(
    revision: u16,
    jag: &JagFile,
) -> Result<Vec<CatalogueLocDefinition>, MapError> {
    match revision {
        274 | 289 => {
            let decoded = catch_unwind(AssertUnwindSafe(|| LocType::unpack(jag)))
                .map_err(|_| MapError::Invalid("location definitions"))?;
            if decoded.is_empty() {
                return Err(MapError::Invalid("missing location definitions"));
            }
            let mut locs = Vec::with_capacity(decoded.len());
            for loc in decoded {
                let width =
                    u8::try_from(loc.width).map_err(|_| MapError::Invalid("location width"))?;
                let length =
                    u8::try_from(loc.length).map_err(|_| MapError::Invalid("location length"))?;
                Footprint { width, length }.validate()?;
                let mut operations = loc.op.into_iter();
                locs.push(CatalogueLocDefinition {
                    name: loc.name,
                    operations: std::array::from_fn(|_| operations.next().flatten()),
                    width,
                    length,
                    active: loc.active,
                    mapfunction: client_cache::optional_u16(loc.mapfunction, "mapfunction id")?,
                });
            }
            Ok(locs)
        }
        377 => decode_indexed_377(
            jag,
            Indexed377Config {
                data_file: "loc.dat",
                index_file: "loc.idx",
                missing_data_error: "missing loc.dat",
                missing_index_error: "missing loc.idx",
                count_error: "location count",
                empty_error: Some("missing location definitions"),
            },
            |bytes, id| {
                let loc = LocType377::decode(&mut Reader377::new(bytes, "loc.dat", id))
                    .map_err(decode_error)?;
                let width =
                    u8::try_from(loc.width).map_err(|_| MapError::Invalid("location width"))?;
                let length =
                    u8::try_from(loc.length).map_err(|_| MapError::Invalid("location length"))?;
                Footprint { width, length }.validate()?;
                Ok(CatalogueLocDefinition {
                    name: if loc.name == "null" {
                        String::new()
                    } else {
                        loc.name
                    },
                    operations: loc.op.unwrap_or_default(),
                    width,
                    length,
                    active: loc.active,
                    mapfunction: client_cache::optional_u16(loc.mapfunction, "mapfunction id")?,
                })
            },
        ),
        _ => Err(MapError::Invalid("revision")),
    }
}

pub(super) fn load_catalogue_npcs(
    revision: u16,
    jag: &JagFile,
) -> Result<Vec<CatalogueNpcDefinition>, MapError> {
    match revision {
        274 | 289 => {
            let decoded = catch_unwind(AssertUnwindSafe(|| NpcType::unpack(jag)))
                .map_err(|_| MapError::Invalid("NPC definitions"))?;
            Ok(decoded
                .into_iter()
                .map(|npc| {
                    let mut operations = npc.op.into_iter();
                    CatalogueNpcDefinition {
                        name: npc.name,
                        operations: std::array::from_fn(|_| operations.next().flatten()),
                    }
                })
                .collect())
        }
        377 => decode_indexed_377(
            jag,
            Indexed377Config {
                data_file: "npc.dat",
                index_file: "npc.idx",
                missing_data_error: "missing npc.dat",
                missing_index_error: "missing npc.idx",
                count_error: "NPC count",
                empty_error: None,
            },
            |bytes, id| {
                let npc = NpcType377::decode(&mut Reader377::new(bytes, "npc.dat", id))
                    .map_err(decode_error)?;
                Ok(CatalogueNpcDefinition {
                    name: if npc.name == "null" {
                        String::new()
                    } else {
                        npc.name
                    },
                    operations: npc.op.unwrap_or_default(),
                })
            },
        ),
        _ => Err(MapError::Invalid("revision")),
    }
}

pub(super) fn load_floor_definitions(
    revision: u16,
    jag: &JagFile,
) -> Result<Vec<FloorDefinition>, MapError> {
    match revision {
        274 | 289 => client_cache::load_floor_definitions(jag),
        377 => {
            let data = jag
                .read("flo.dat")
                .ok_or(MapError::Invalid("missing flo.dat"))?;
            let mut records = Reader377::new(&data, "flo.dat", 0);
            let count = records.g2().map_err(decode_error)? as usize;
            if count == 0 {
                return Err(MapError::Invalid("missing floor definitions"));
            }
            let mut floors = Vec::with_capacity(count);
            // The raster consumes unjittered HSL, never the randomized overlay_hsl.
            let mut random = || 0.5;
            for id in 0..count {
                records.record = id;
                let floor = FloType377::decode(&mut records, &mut random).map_err(decode_error)?;
                floors.push(FloorDefinition {
                    colour: floor.colour as u32 & 0x00ff_ffff,
                    texture: u8::try_from(floor.texture).ok(),
                    saturation: floor.saturation,
                    lightness: floor.lightness,
                    chroma: floor.chroma,
                    underlay_hue: floor.underlay_hue,
                });
            }
            records.finish().map_err(decode_error)?;
            Ok(floors)
        }
        _ => Err(MapError::Invalid("revision")),
    }
}

fn decode_error(error: DecodeError377) -> MapError {
    MapError::Io(std::io::Error::new(std::io::ErrorKind::InvalidData, error))
}

#[cfg(test)]
#[path = "cache_revision_tests.rs"]
mod tests;
