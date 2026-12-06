use std::collections::BTreeMap;
use std::path::Path;

use crate::ScriptId;

use super::bytes::Cursor;
use super::opcode::OpcodeTable;
use super::{Instruction, LoadError, Operand, Script};

const COMPILER_VERSION: i32 = 27;
const MIN_SCRIPT_LENGTH: usize = 16;

pub(super) fn load_scripts(
    dat_path: &Path,
    idx_path: &Path,
    opcodes: &OpcodeTable,
) -> Result<BTreeMap<ScriptId, Script>, LoadError> {
    let dat_bytes = super::bytes::read_file(dat_path)?;
    let idx_bytes = super::bytes::read_file(idx_path)?;
    let mut dat = Cursor::new(dat_path, &dat_bytes, 0);
    let mut idx = Cursor::new(idx_path, &idx_bytes, 0);
    let entry_count = read_header(&mut dat, &mut idx, dat_path)?;
    let mut scripts = BTreeMap::new();
    for raw_id in 0..entry_count {
        let size_offset = idx.offset();
        let size = idx.i32()?;
        if size < 0 {
            return Err(LoadError::invalid(
                idx_path,
                size_offset,
                "negative script size",
            ));
        }
        if size == 0 {
            continue;
        }
        let (base, bytes) = dat.take_with_offset(size as usize)?;
        let script = decode_script(dat_path, bytes, base, ScriptId(raw_id), opcodes)?;
        scripts.insert(script.id, script);
    }
    idx.finish()?;
    dat.finish()?;
    Ok(scripts)
}

fn read_header(
    dat: &mut Cursor<'_>,
    idx: &mut Cursor<'_>,
    dat_path: &Path,
) -> Result<u32, LoadError> {
    let entry_count_offset = dat.offset();
    let entry_count = dat.i32()?;
    if entry_count < 0 {
        return Err(LoadError::invalid(
            dat_path,
            entry_count_offset,
            "negative script count",
        ));
    }
    idx.skip(4)?;
    let version_offset = dat.offset();
    let version = dat.i32()?;
    if version != COMPILER_VERSION {
        return Err(LoadError::invalid(
            dat_path,
            version_offset,
            format!("script compiler version {version}, expected {COMPILER_VERSION}"),
        ));
    }
    Ok(entry_count as u32)
}

fn decode_script(
    path: &Path,
    bytes: &[u8],
    base: usize,
    id: ScriptId,
    opcodes: &OpcodeTable,
) -> Result<Script, LoadError> {
    let (trailer_start, trailer) = parse_trailer(path, bytes, base)?;
    let mut cursor = Cursor::new(path, &bytes[..trailer_start], base);
    let head = parse_head(path, &mut cursor)?;
    let code = decode_code(path, &mut cursor, opcodes)?;
    Ok(Script {
        id,
        name: head.name,
        source: head.source,
        lookup: head.lookup,
        params: head.params,
        int_locals: trailer.int_locals,
        string_locals: trailer.string_locals,
        int_args: trailer.int_args,
        string_args: trailer.string_args,
        code,
        switches: trailer.switches,
        lines: head.lines,
    })
}

fn parse_trailer(path: &Path, bytes: &[u8], base: usize) -> Result<(usize, Trailer), LoadError> {
    let (trailer_start, trailer_end) = trailer_bounds(path, bytes, base)?;
    let mut trailer = Cursor::new(
        path,
        &bytes[trailer_start..trailer_end],
        base + trailer_start,
    );
    let _ = trailer.i32()?;
    let int_locals = trailer.u16()?;
    let string_locals = trailer.u16()?;
    let int_args = trailer.u16()?;
    let string_args = trailer.u16()?;
    let switch_count = trailer.u8()?;
    let switches = parse_switches(&mut trailer, switch_count)?;
    trailer.finish()?;
    Ok((
        trailer_start,
        Trailer {
            int_locals,
            string_locals,
            int_args,
            string_args,
            switches,
        },
    ))
}

fn trailer_bounds(path: &Path, bytes: &[u8], base: usize) -> Result<(usize, usize), LoadError> {
    if bytes.len() < MIN_SCRIPT_LENGTH {
        return Err(LoadError::invalid(
            path,
            base,
            "script is shorter than the engine minimum",
        ));
    }
    let trailer_length_offset = base + bytes.len() - 2;
    let trailer_length = usize::from(u16::from_be_bytes([
        bytes[bytes.len() - 2],
        bytes[bytes.len() - 1],
    ]));
    let trailer_start = bytes
        .len()
        .checked_sub(trailer_length.saturating_add(14))
        .ok_or_else(|| {
            LoadError::invalid(
                path,
                trailer_length_offset,
                "script trailer starts before the file",
            )
        })?;
    let trailer_end = bytes.len() - 2;
    if trailer_start > trailer_end {
        return Err(LoadError::invalid(
            path,
            trailer_length_offset,
            "script trailer starts after its end",
        ));
    }
    Ok((trailer_start, trailer_end))
}

fn parse_switches(
    trailer: &mut Cursor<'_>,
    switch_count: u8,
) -> Result<Vec<BTreeMap<i32, i32>>, LoadError> {
    let mut switches = Vec::with_capacity(usize::from(switch_count));
    for _ in 0..switch_count {
        let count = trailer.u16()?;
        let mut table = BTreeMap::new();
        for _ in 0..count {
            table.insert(trailer.i32()?, trailer.i32()?);
        }
        switches.push(table);
    }
    Ok(switches)
}

fn parse_head(path: &Path, head: &mut Cursor<'_>) -> Result<Head, LoadError> {
    let name = head.string(0)?;
    let source = sanitize_source(head.string(0)?);
    let lookup = head.i32()?;
    let parameter_count = usize::from(head.u8()?);
    let params = head.take(parameter_count)?.to_vec();
    let line_count = head.u16()?;
    let lines = parse_lines(path, head, line_count)?;
    Ok(Head {
        name,
        source,
        lookup,
        params,
        lines,
    })
}

fn parse_lines(
    path: &Path,
    head: &mut Cursor<'_>,
    line_count: u16,
) -> Result<BTreeMap<u32, u32>, LoadError> {
    let mut lines = BTreeMap::new();
    for _ in 0..line_count {
        let pc_offset = head.offset();
        let pc = head.i32()?;
        let line = head.i32()?;
        let pc = u32::try_from(pc).map_err(|_| {
            LoadError::invalid(
                path,
                pc_offset,
                "negative script line-table program counter",
            )
        })?;
        let line = u32::try_from(line)
            .map_err(|_| LoadError::invalid(path, pc_offset + 4, "negative source line number"))?;
        lines.insert(pc, line);
    }
    Ok(lines)
}

fn decode_code(
    path: &Path,
    head: &mut Cursor<'_>,
    opcodes: &OpcodeTable,
) -> Result<Vec<Instruction>, LoadError> {
    let mut code = Vec::new();
    let byte_operand_exceptions = &opcodes.byte_operand_exceptions;
    while head.remaining() > 0 {
        let opcode_offset = head.offset();
        let opcode = head.u16()?;
        if !opcodes.by_number.contains_key(&opcode) {
            return Err(LoadError::invalid(
                path,
                opcode_offset,
                format!("script uses unknown opcode {opcode}"),
            ));
        }
        let operand = if opcode == opcodes.string_operand {
            Operand::Text(head.string(0)?)
        } else if opcode > 100 || byte_operand_exceptions.contains(&opcode) {
            Operand::Int(i32::from(head.u8()?))
        } else {
            Operand::Int(head.i32()?)
        };
        if code.len() >= u32::MAX as usize {
            return Err(LoadError::invalid(
                path,
                opcode_offset,
                "script program counter exceeds u32",
            ));
        }
        code.push(Instruction { opcode, operand });
    }
    Ok(code)
}

struct Trailer {
    int_locals: u16,
    string_locals: u16,
    int_args: u16,
    string_args: u16,
    switches: Vec<BTreeMap<i32, i32>>,
}

struct Head {
    name: Box<str>,
    source: Box<str>,
    lookup: i32,
    params: Vec<u8>,
    lines: BTreeMap<u32, u32>,
}

fn sanitize_source(source: Box<str>) -> Box<str> {
    if let Some(stripped) = strip_scripts_dir(&source) {
        return stripped;
    }
    if !source.contains('\\') {
        if source.starts_with('/') {
            return basename(&source);
        }
        return source;
    }
    let normalized = source.replace('\\', "/");
    if let Some(stripped) = strip_scripts_dir(&normalized) {
        return stripped;
    }
    let absolute = normalized.starts_with('/') || normalized.as_bytes().get(1) == Some(&b':');
    if absolute {
        basename(&normalized)
    } else {
        normalized.into_boxed_str()
    }
}

fn strip_scripts_dir(source: &str) -> Option<Box<str>> {
    source.find("scripts/").map(|start| source[start..].into())
}

fn basename(source: &str) -> Box<str> {
    match source.rsplit('/').next() {
        Some(name) => name.into(),
        None => String::new().into_boxed_str(),
    }
}
