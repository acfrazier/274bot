//! Revision-377 LocDefs built with the engine's server-then-client LocType decode.
//!
//! The server engine initializes each LocType from `server/loc.dat`, overlays
//! `client/config/loc.dat`, and runs `postDecode`. The 377 client decoder has a
//! different `breakroutefinding` postpass, so its final `blockwalk` and
//! `blockrange` values are not collision authority.

use api::obj_names::LocDefs;
use client_adapter::config::config_377::{DecodeError377, DecodeErrorKind377, Reader377};
use client_adapter::config::LocType;

/// Build collision definitions with the exact engine field defaults, opcode
/// order, field values, and active postpass; leave client `loc_types` intact
/// for navpois. The engine's server count bounds the LocType table it exposes.
pub(crate) fn from_server_and_client(
    loc_types: &mut [LocType],
    server_dat: &[u8],
    client_dat: Option<&[u8]>,
) -> Result<LocDefs, DecodeError377> {
    let mut server = Reader377::new(server_dat, "server/loc.dat", 0);
    let server_count = server.g2()? as usize;
    let Some(client_dat) = client_dat else {
        return Err(DecodeError377 {
            table: "loc.dat",
            record: 0,
            offset: 0,
            kind: DecodeErrorKind377::MissingMember,
        });
    };
    let mut client = Reader377::new(client_dat, "loc.dat", 0);
    let client_count = client.g2()? as usize;
    if client_count != loc_types.len() {
        return Err(client.error(DecodeErrorKind377::InvalidValue(
            "client loc.dat count does not match decoded cache table",
        )));
    }
    if server_count > loc_types.len() {
        return Err(server.error(DecodeErrorKind377::InvalidValue(
            "server loc.dat count exceeds decoded client table",
        )));
    }

    let mut records = Vec::with_capacity(server_count);
    for id in 0..server_count {
        records.push(decode_record_pair(&mut server, &mut client, loc_types, id)?);
    }

    for (loc_type, record) in loc_types.iter_mut().zip(&records) {
        apply_collision_fields(loc_type, record.engine);
    }
    let definitions = client_adapter::loc_defs_from_locs(&loc_types[..server_count]);
    for (loc_type, record) in loc_types.iter_mut().zip(&records) {
        apply_collision_fields(loc_type, record.client);
    }
    Ok(definitions)
}

/// Decode one loc id from both the server and client readers, returning the
/// engine and client collision fields for that record.
fn decode_record_pair(
    server: &mut Reader377<'_>,
    client: &mut Reader377<'_>,
    loc_types: &[LocType],
    id: usize,
) -> Result<LocCollisionRecord, DecodeError377> {
    server.record = id;
    client.record = id;
    let mut fields = EngineLocFields::default();
    decode_loc_record(server, &mut fields)?;
    decode_loc_record(client, &mut fields)?;
    let Some(loc_type) = loc_types.get(id) else {
        return Err(server.error(DecodeErrorKind377::InvalidValue(
            "server loc id is outside decoded client table",
        )));
    };
    if loc_type.id != id as i32 {
        return Err(server.error(DecodeErrorKind377::InvalidValue(
            "decoded client loc id does not match server table ordinal",
        )));
    }
    Ok(LocCollisionRecord {
        engine: fields.collision_fields(),
        client: CollisionFields::from(loc_type),
    })
}

#[derive(Clone, Copy)]
struct LocCollisionRecord {
    engine: CollisionFields,
    client: CollisionFields,
}

#[derive(Clone, Copy)]
struct CollisionFields {
    width: i32,
    length: i32,
    block_walk: bool,
    block_range: bool,
    active: bool,
}

impl CollisionFields {
    fn from(loc_type: &LocType) -> Self {
        Self {
            width: loc_type.width,
            length: loc_type.length,
            block_walk: loc_type.blockwalk,
            block_range: loc_type.blockrange,
            active: loc_type.active,
        }
    }
}

fn apply_collision_fields(loc_type: &mut LocType, fields: CollisionFields) {
    loc_type.width = fields.width;
    loc_type.length = fields.length;
    loc_type.blockwalk = fields.block_walk;
    loc_type.blockrange = fields.block_range;
    loc_type.active = fields.active;
}

struct EngineLocFields {
    width: i32,
    length: i32,
    block_walk: bool,
    block_range: bool,
    active: i32,
    models_present: bool,
    shapes_present: bool,
    first_shape: Option<i32>,
    actions_present: bool,
}

impl Default for EngineLocFields {
    fn default() -> Self {
        Self {
            width: 1,
            length: 1,
            block_walk: true,
            block_range: true,
            active: -1,
            models_present: false,
            shapes_present: false,
            first_shape: None,
            actions_present: false,
        }
    }
}

impl EngineLocFields {
    fn collision_fields(&self) -> CollisionFields {
        let active = if self.active != -1 {
            self.active != 0
        } else {
            (self.models_present && (!self.shapes_present || self.first_shape == Some(10)))
                || self.actions_present
        };
        CollisionFields {
            width: self.width,
            length: self.length,
            block_walk: self.block_walk,
            block_range: self.block_range,
            active,
        }
    }
}

fn decode_loc_record(
    reader: &mut Reader377<'_>,
    fields: &mut EngineLocFields,
) -> Result<(), DecodeError377> {
    loop {
        let opcode = reader.g1()?;
        if opcode == 0 {
            return Ok(());
        }
        match opcode {
            1..=19 => decode_loc_opcode_a(reader, fields, opcode)?,
            20..=39 => decode_loc_opcode_b(reader, fields, opcode)?,
            40..=248 => decode_loc_opcode_mid(reader, fields, opcode)?,
            249 => decode_opcode_249(reader)?,
            250 => skip_jag_string(reader)?,
            _ => return Err(reader.unknown(opcode)),
        }
    }
}

/// Opcodes 1..=19: model/shape tables and the simple field setters.
fn decode_loc_opcode_a(
    reader: &mut Reader377<'_>,
    fields: &mut EngineLocFields,
    opcode: i32,
) -> Result<(), DecodeError377> {
    match opcode {
        1 => decode_model_shapes(reader, fields)?,
        2 | 3 => skip_jag_string(reader)?,
        5 => decode_model_count(reader, fields)?,
        14 => fields.width = reader.g1()?,
        15 => fields.length = reader.g1()?,
        17 => fields.block_walk = false,
        18 => fields.block_range = false,
        19 => fields.active = reader.g1()?,
        _ => return Err(reader.unknown(opcode)),
    }
    Ok(())
}

/// Opcodes 20..=39: the small fixed-width skips and the action strings.
fn decode_loc_opcode_b(
    reader: &mut Reader377<'_>,
    fields: &mut EngineLocFields,
    opcode: i32,
) -> Result<(), DecodeError377> {
    match opcode {
        21 | 22 | 23 | 25 => {}
        24 => {
            reader.g2()?;
        }
        28 => {
            reader.g1()?;
        }
        29 | 39 => {
            reader.g1b()?;
        }
        30..=34 => {
            fields.actions_present = true;
            skip_jag_string(reader)?;
        }
        _ => return Err(reader.unknown(opcode)),
    }
    Ok(())
}

/// Opcodes 40..=248: the wider fixed-width skips and the two multi-read
/// records (77 and 249's neighbours live below).
fn decode_loc_opcode_mid(
    reader: &mut Reader377<'_>,
    _fields: &mut EngineLocFields,
    opcode: i32,
) -> Result<(), DecodeError377> {
    match opcode {
        40 => {
            let count = reader.g1()? as usize;
            reader.take(count * 4)?;
        }
        60 | 61 | 65..=68 => {
            reader.g2()?;
        }
        62 | 64 | 73 | 74 => {}
        69 | 75 => {
            reader.g1()?;
        }
        70..=72 => {
            reader.g2b()?;
        }
        77 => decode_opcode_77(reader)?,
        _ => return Err(reader.unknown(opcode)),
    }
    Ok(())
}

/// Opcode 1: a model/shape table. The first shape id is the engine's `first_shape`.
fn decode_model_shapes(
    reader: &mut Reader377<'_>,
    fields: &mut EngineLocFields,
) -> Result<(), DecodeError377> {
    let count = reader.g1()? as usize;
    fields.models_present = true;
    fields.shapes_present = true;
    fields.first_shape = None;
    for index in 0..count {
        reader.g2()?;
        let shape = reader.g1()?;
        if index == 0 {
            fields.first_shape = Some(shape);
        }
    }
    Ok(())
}

/// Opcode 5: a model count with no shapes, so `shapes_present` stays false.
fn decode_model_count(
    reader: &mut Reader377<'_>,
    fields: &mut EngineLocFields,
) -> Result<(), DecodeError377> {
    let count = reader.g1()? as usize;
    fields.models_present = true;
    fields.shapes_present = false;
    fields.first_shape = None;
    reader.take(count * 2)?;
    Ok(())
}

/// Opcode 77: two shorts, then a count-prefixed pair table.
fn decode_opcode_77(reader: &mut Reader377<'_>) -> Result<(), DecodeError377> {
    reader.g2()?;
    reader.g2()?;
    let count = reader.g1()? as usize + 1;
    reader.take(count * 2)?;
    Ok(())
}

/// Opcode 249: a count-prefixed table where flag 1 is followed by a string and
/// any other flag by four raw bytes.
fn decode_opcode_249(reader: &mut Reader377<'_>) -> Result<(), DecodeError377> {
    let count = reader.g1()? as usize;
    for _ in 0..count {
        reader.g3()?;
        if reader.g1()? == 1 {
            skip_jag_string(reader)?;
        } else {
            reader.take(4)?;
        }
    }
    Ok(())
}

fn skip_jag_string(reader: &mut Reader377<'_>) -> Result<(), DecodeError377> {
    let length = reader.data[reader.pos..]
        .iter()
        .position(|&byte| byte == 10)
        .ok_or_else(|| reader.error(DecodeErrorKind377::UnexpectedEof))?;
    reader.take(length + 1)?;
    Ok(())
}
