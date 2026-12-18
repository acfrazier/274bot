//! Extended server pack decoders (`npc.dat`, `struct.dat`, `dbtable.dat`, `dbrow.dat`).

use std::collections::BTreeMap;
use std::path::Path;

use super::bytes::{self, Cursor};
use super::pack::{decode_params, index_i32};
use super::{ConfigValue, DbRow, DbTable, LoadError, NpcConfig, StructConfig};

const STRING_TYPE: u8 = b's';

pub(super) struct ExtraPacks {
    pub(super) npcs: BTreeMap<i32, NpcConfig>,
    pub(super) structs: BTreeMap<i32, StructConfig>,
    pub(super) dbtables: BTreeMap<i32, DbTable>,
    pub(super) dbrows: BTreeMap<i32, DbRow>,
}

pub(super) fn load_optional(server_dir: &Path) -> Result<ExtraPacks, LoadError> {
    let npcs = load_if_exists(server_dir, "npc.dat", decode_npc)?;
    let structs = load_if_exists(server_dir, "struct.dat", decode_struct)?;
    let dbtables = load_if_exists(server_dir, "dbtable.dat", decode_dbtable)?;
    let dbrows = load_if_exists(server_dir, "dbrow.dat", decode_dbrow)?;
    Ok(ExtraPacks {
        npcs: index_i32(npcs),
        structs: index_i32(structs),
        dbtables: index_i32(dbtables),
        dbrows: index_i32(dbrows),
    })
}

fn load_if_exists<T>(
    server_dir: &Path,
    filename: &str,
    mut decode: impl FnMut(&mut Cursor<'_>) -> Result<T, LoadError>,
) -> Result<Vec<T>, LoadError> {
    let path = server_dir.join(filename);
    if !path.exists() {
        return Ok(Vec::new());
    }
    let data = bytes::read_file(&path)?;
    let mut cursor = Cursor::new(&path, &data, 0);
    let count = cursor.u16()?;
    let mut out = Vec::with_capacity(usize::from(count));
    for _ in 0..count {
        out.push(decode(&mut cursor)?);
    }
    cursor.finish()?;
    Ok(out)
}

fn decode_npc(cursor: &mut Cursor<'_>) -> Result<NpcConfig, LoadError> {
    let mut cfg = NpcConfig {
        attackrange: 1,
        ..NpcConfig::default()
    };
    loop {
        let off = cursor.offset();
        let code = cursor.u8()?;
        if code == 0 {
            return Ok(cfg);
        }
        decode_npc_field(cursor, &mut cfg, code, off)?;
    }
}

fn decode_npc_field(
    cursor: &mut Cursor<'_>,
    cfg: &mut NpcConfig,
    code: u8,
    off: usize,
) -> Result<(), LoadError> {
    match code {
        18 => cfg.category = Some(i32::from(cursor.u16()?)),
        26 | 27 | 203 | 204 | 214 => cursor.skip(2)?,
        74..=79 => cfg.stats[usize::from(code - 74)] = cursor.u16()?,
        202 | 206 | 208 | 209 | 210 => cursor.skip(1)?,
        207 => cfg.attackrange = cursor.u16()?,
        211 | 213 => {}
        212 => {
            let count = usize::from(cursor.u8()?);
            cursor.skip(count * 5)?;
        }
        249 => cfg.params = decode_params(cursor)?,
        250 => cfg.name = cursor.string(10)?,
        _ => return Err(cursor.unsupported_code("npc", code, off)),
    }
    Ok(())
}

fn decode_struct(cursor: &mut Cursor<'_>) -> Result<StructConfig, LoadError> {
    let mut cfg = StructConfig::default();
    loop {
        let off = cursor.offset();
        match cursor.u8()? {
            0 => return Ok(cfg),
            249 => cfg.params = decode_params(cursor)?,
            250 => cfg.name = cursor.string(10)?,
            code => return Err(cursor.unsupported_code("struct", code, off)),
        }
    }
}

fn decode_dbtable(cursor: &mut Cursor<'_>) -> Result<DbTable, LoadError> {
    let mut tbl = DbTable::default();
    loop {
        let off = cursor.offset();
        match cursor.u8()? {
            0 => return Ok(tbl),
            1 => decode_dbtable_columns(cursor, &mut tbl)?,
            250 => tbl.name = cursor.string(10)?,
            251 => {
                let n = usize::from(cursor.u8()?);
                for _ in 0..n {
                    let _ = cursor.string(10)?;
                }
            }
            252 => {
                let n = usize::from(cursor.u8()?);
                cursor.skip(n)?;
            }
            code => return Err(cursor.unsupported_code("dbtable", code, off)),
        }
    }
}

fn decode_dbtable_columns(cursor: &mut Cursor<'_>, tbl: &mut DbTable) -> Result<(), LoadError> {
    let num_cols = usize::from(cursor.u8()?);
    tbl.types = vec![Vec::new(); num_cols];
    tbl.defaults = vec![Vec::new(); num_cols];
    loop {
        let setting = cursor.u8()?;
        if setting == 255 {
            return Ok(());
        }
        let col = usize::from(setting & 0x7f);
        let has_default = (setting & 0x80) != 0;
        let types = decode_type_list(cursor)?;
        let defaults = if has_default {
            decode_db_values(cursor, &types)?
        } else {
            Vec::new()
        };
        if col < tbl.types.len() {
            tbl.types[col] = types;
            tbl.defaults[col] = defaults;
        }
    }
}

fn decode_dbrow(cursor: &mut Cursor<'_>) -> Result<DbRow, LoadError> {
    let mut row = DbRow::default();
    loop {
        let off = cursor.offset();
        match cursor.u8()? {
            0 => return Ok(row),
            3 => decode_dbrow_columns(cursor, &mut row)?,
            4 => row.table_id = i32::from(cursor.u16()?),
            250 => row.name = cursor.string(10)?,
            code => return Err(cursor.unsupported_code("dbrow", code, off)),
        }
    }
}

fn decode_dbrow_columns(cursor: &mut Cursor<'_>, row: &mut DbRow) -> Result<(), LoadError> {
    let num_cols = usize::from(cursor.u8()?);
    row.types = vec![Vec::new(); num_cols];
    row.values = vec![Vec::new(); num_cols];
    loop {
        let col_byte = cursor.u8()?;
        if col_byte == 255 {
            return Ok(());
        }
        let col = usize::from(col_byte);
        let types = decode_type_list(cursor)?;
        let vals = decode_db_values(cursor, &types)?;
        if col < row.types.len() {
            row.types[col] = types;
            row.values[col] = vals;
        }
    }
}

fn decode_type_list(cursor: &mut Cursor<'_>) -> Result<Vec<u8>, LoadError> {
    let n = usize::from(cursor.u8()?);
    let mut types = Vec::with_capacity(n);
    for _ in 0..n {
        types.push(cursor.u8()?);
    }
    Ok(types)
}

fn decode_db_values(cursor: &mut Cursor<'_>, types: &[u8]) -> Result<Vec<ConfigValue>, LoadError> {
    let field_count = usize::from(cursor.u8()?);
    let mut vals = Vec::with_capacity(field_count * types.len());
    for _ in 0..field_count {
        for &ty in types {
            if ty == STRING_TYPE {
                vals.push(ConfigValue::Text(cursor.string(10)?));
            } else {
                vals.push(ConfigValue::Int(cursor.i32()?));
            }
        }
    }
    Ok(vals)
}
