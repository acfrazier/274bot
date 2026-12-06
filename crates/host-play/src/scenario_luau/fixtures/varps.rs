use super::*;

pub(in crate::scenario_luau) struct Cursor<'a> {
    bytes: &'a [u8],
    offset: usize,
    label: &'static str,
}

impl<'a> Cursor<'a> {
    pub(in crate::scenario_luau) fn new(bytes: &'a [u8], label: &'static str) -> Self {
        Self {
            bytes,
            offset: 0,
            label,
        }
    }

    pub(in crate::scenario_luau) fn byte(&mut self) -> Result<u8, String> {
        let value = *self
            .bytes
            .get(self.offset)
            .ok_or_else(|| format!("{} is truncated at byte {}", self.label, self.offset))?;
        self.offset += 1;
        Ok(value)
    }

    pub(in crate::scenario_luau) fn u16(&mut self) -> Result<u16, String> {
        let high = self.byte()?;
        let low = self.byte()?;
        Ok(u16::from_be_bytes([high, low]))
    }

    pub(in crate::scenario_luau) fn packed_name(&mut self) -> Result<String, String> {
        let start = self.offset;
        while let Some(byte) = self.bytes.get(self.offset) {
            // Engine Packet.gjstr defaults to LF, not NUL.
            if *byte == b'\n' {
                let string = std::str::from_utf8(&self.bytes[start..self.offset])
                    .map_err(|_| format!("{} contains invalid UTF-8", self.label))?
                    .to_owned();
                self.offset += 1;
                return Ok(string);
            }
            self.offset += 1;
        }
        Err(format!("{} has an unterminated string", self.label))
    }

    pub(in crate::scenario_luau) fn finish(self) -> Result<(), String> {
        if self.offset != self.bytes.len() {
            return Err(format!("{} contains trailing bytes", self.label));
        }
        Ok(())
    }
}

pub(in crate::scenario_luau) fn decode_varp_and_varbit_records_with_archive(
    server_varp_bytes: Vec<u8>,
    server_varbit_bytes: Vec<u8>,
    config_bytes: Vec<u8>,
) -> Result<(Vec<VarpDefinition>, Vec<RawVarbitDefinition>), String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        decode_archive_records(server_varp_bytes, server_varbit_bytes, config_bytes)
    }))
    .map_err(|_| "selected client config archive could not be decoded".to_string())?
}

fn decode_archive_records(
    server_varp_bytes: Vec<u8>,
    server_varbit_bytes: Vec<u8>,
    config_bytes: Vec<u8>,
) -> Result<(Vec<VarpDefinition>, Vec<RawVarbitDefinition>), String> {
    let jag = JagFile::new(config_bytes);
    let client_varp_bytes = jag
        .read("varp.dat")
        .ok_or_else(|| "selected client config has no varp.dat".to_string())?;
    let client_varbit_bytes = jag
        .read("varbit.dat")
        .ok_or_else(|| "selected client config has no varbit.dat".to_string())?;
    let varps = decode_varps(&server_varp_bytes, &client_varp_bytes)?;
    let varbits = decode_varbits(&server_varbit_bytes, &client_varbit_bytes)?;
    Ok((varps, varbits))
}

pub(in crate::scenario_luau) fn decode_varps(
    server_bytes: &[u8],
    client_bytes: &[u8],
) -> Result<Vec<VarpDefinition>, String> {
    let mut server = Cursor::new(server_bytes, "server varp.dat");
    let mut client = Cursor::new(client_bytes, "client varp.dat");
    let server_count = usize::from(server.u16()?);
    let client_count = usize::from(client.u16()?);
    if server_count != client_count {
        return Err("client and server varp counts do not match".into());
    }
    let mut definitions = Vec::with_capacity(server_count);
    for _ in 0..server_count {
        let mut definition = VarpDefinition {
            debug_name: String::new(),
            kind: VariableKind::Integer,
            scope: 0,
            client_code: 0,
            protect: true,
            transmit: false,
        };
        decode_varp_record(&mut server, &mut definition)?;
        decode_varp_record(&mut client, &mut definition)?;
        definitions.push(definition);
    }
    server.finish()?;
    client.finish()?;
    Ok(definitions)
}

pub(in crate::scenario_luau) fn decode_varp_record(
    cursor: &mut Cursor<'_>,
    definition: &mut VarpDefinition,
) -> Result<(), String> {
    loop {
        let code_offset = cursor.offset;
        let code = cursor.byte()?;
        match code {
            0 => return Ok(()),
            1 => definition.scope = cursor.byte()?,
            2 => definition.kind = decode_variable_kind(cursor)?,
            4 => definition.protect = false,
            5 => definition.client_code = cursor.u16()?,
            6 => definition.transmit = true,
            250 => definition.debug_name = cursor.packed_name()?,
            _ => {
                return Err(format!(
                    "{} has unsupported opcode {code} at byte {code_offset}",
                    cursor.label
                ));
            }
        }
    }
}

fn decode_variable_kind(cursor: &mut Cursor<'_>) -> Result<VariableKind, String> {
    Ok(match cursor.byte()? {
        b'i' => VariableKind::Integer,
        b's' => VariableKind::String,
        type_code => VariableKind::Unsupported(type_code),
    })
}

pub(in crate::scenario_luau) fn decode_varbits(
    server_bytes: &[u8],
    client_bytes: &[u8],
) -> Result<Vec<RawVarbitDefinition>, String> {
    let mut server = Cursor::new(server_bytes, "server varbit.dat");
    let mut client = Cursor::new(client_bytes, "client varbit.dat");
    let server_count = usize::from(server.u16()?);
    let client_count = usize::from(client.u16()?);
    if server_count != client_count {
        return Err("client and server varbit counts do not match".into());
    }
    let mut definitions = Vec::with_capacity(server_count);
    for _ in 0..server_count {
        let mut definition = RawVarbitDefinition {
            debug_name: String::new(),
            base_varp: -1,
            start_bit: u8::MAX,
            end_bit: u8::MAX,
        };
        decode_varbit_record(&mut server, &mut definition)?;
        decode_varbit_record(&mut client, &mut definition)?;
        let undefined = definition.base_varp < 0
            && definition.start_bit == u8::MAX
            && definition.end_bit == u8::MAX;
        if !undefined
            && (definition.base_varp < 0
                || definition.start_bit > definition.end_bit
                || definition.end_bit >= 32)
        {
            return Err("varbit definitions contain invalid inclusive bit bounds".into());
        }
        definitions.push(definition);
    }
    server.finish()?;
    client.finish()?;
    Ok(definitions)
}

pub(in crate::scenario_luau) fn decode_varbit_record(
    cursor: &mut Cursor<'_>,
    definition: &mut RawVarbitDefinition,
) -> Result<(), String> {
    loop {
        let code = cursor.byte()?;
        match code {
            0 => return Ok(()),
            1 => {
                definition.base_varp = i32::from(cursor.u16()?);
                definition.start_bit = cursor.byte()?;
                definition.end_bit = cursor.byte()?;
            }
            250 => definition.debug_name = cursor.packed_name()?,
            _ => {
                return Err(format!("{} has unsupported opcode {code}", cursor.label));
            }
        }
    }
}

pub(in crate::scenario_luau) fn validate_unique_variable_names(
    variables: &BTreeMap<String, VariableDefinition>,
) -> Result<(), String> {
    for (name, variable) in variables {
        if name != &variable.name {
            return Err("variable name index is inconsistent".into());
        }
    }
    Ok(())
}
