//! Bounded structured-clone subset used by the in-Play BroadcastChannel broker.
//!
//! Values cross the isolate boundary as bytes in the existing FlatBuffer wire.
//! The codec deliberately accepts only the JSON-shaped values JiveKQ sends;
//! functions, typed arrays, non-finite numbers and oversized graphs fail closed.

use serde_json::{Map, Number, Value};

/// A rejected value in the bounded channel codec.
#[derive(Debug, thiserror::Error)]
pub enum ChannelError {
    #[error("BroadcastChannel message exceeds 16384 bytes")]
    MessageTooLarge,
    #[error("callback argument list exceeds 128 entries")]
    ArgumentListTooLong,
    #[error("BroadcastChannel message nesting exceeds 8")]
    NestingTooDeep,
    #[error("BroadcastChannel message has too many values")]
    TooManyValues,
    #[error("BroadcastChannel array exceeds 128 entries")]
    ArrayTooLong,
    #[error("BroadcastChannel object exceeds 128 fields")]
    ObjectTooLarge,
    #[error("BroadcastChannel string exceeds 1024 bytes")]
    StringTooLong,
    #[error("BroadcastChannel message has trailing bytes")]
    TrailingBytes,
    #[error("BroadcastChannel number is not finite")]
    NumberNotFinite,
    #[error("BroadcastChannel object has duplicate field")]
    DuplicateField,
    #[error("BroadcastChannel message has unknown value tag")]
    UnknownTag,
    #[error("BroadcastChannel message is truncated")]
    Truncated,
    #[error("BroadcastChannel string is not UTF-8")]
    InvalidUtf8,
}

pub const MAX_CHANNEL_BYTES: usize = 16 * 1024;
const MAX_DEPTH: usize = 8;
const MAX_NODES: usize = 512;
const MAX_STRING_BYTES: usize = 1024;
/// Most entries one array or object may hold.
pub const MAX_COLLECTION: usize = 128;

const NULL: u8 = 0;
const FALSE: u8 = 1;
const TRUE: u8 = 2;
const NUMBER: u8 = 3;
const STRING: u8 = 4;
const ARRAY: u8 = 5;
const OBJECT: u8 = 6;

pub fn encode(value: &Value) -> Result<Vec<u8>, ChannelError> {
    let mut out = Vec::with_capacity(256);
    let mut nodes = 0;
    encode_value(value, 0, &mut nodes, &mut out)?;
    if out.len() > MAX_CHANNEL_BYTES {
        return Err(ChannelError::MessageTooLarge);
    }
    Ok(out)
}

/// Encode a borrowed callback argument list in the same bounded clone format.
/// The list's values stay with the native continuation, rather than being cloned.
pub fn encode_arguments(values: &[Value]) -> Result<Vec<u8>, ChannelError> {
    if values.len() > MAX_COLLECTION {
        return Err(ChannelError::ArgumentListTooLong);
    }
    let mut out = Vec::with_capacity(256);
    out.push(ARRAY);
    put_len(values.len(), &mut out);
    let mut nodes = 1;
    for value in values {
        encode_value(value, 1, &mut nodes, &mut out)?;
    }
    Ok(out)
}

fn encode_value(
    value: &Value,
    depth: usize,
    nodes: &mut usize,
    out: &mut Vec<u8>,
) -> Result<(), ChannelError> {
    if depth > MAX_DEPTH {
        return Err(ChannelError::NestingTooDeep);
    }
    *nodes += 1;
    if *nodes > MAX_NODES {
        return Err(ChannelError::TooManyValues);
    }
    match value {
        Value::Null => out.push(NULL),
        Value::Bool(flag) => out.push(if *flag { TRUE } else { FALSE }),
        Value::Number(number) => encode_number(number, out)?,
        Value::String(text) => {
            out.push(STRING);
            put_text(text, out)?;
        }
        Value::Array(values) => encode_array(values, depth, nodes, out)?,
        Value::Object(fields) => encode_object(fields, depth, nodes, out)?,
    }
    if out.len() > MAX_CHANNEL_BYTES {
        return Err(ChannelError::MessageTooLarge);
    }
    Ok(())
}

fn encode_number(number: &Number, out: &mut Vec<u8>) -> Result<(), ChannelError> {
    let number = number
        .as_f64()
        .filter(|number| number.is_finite())
        .ok_or(ChannelError::NumberNotFinite)?;
    out.push(NUMBER);
    out.extend_from_slice(&number.to_le_bytes());
    Ok(())
}

fn encode_array(
    values: &[Value],
    depth: usize,
    nodes: &mut usize,
    out: &mut Vec<u8>,
) -> Result<(), ChannelError> {
    if values.len() > MAX_COLLECTION {
        return Err(ChannelError::ArrayTooLong);
    }
    out.push(ARRAY);
    put_len(values.len(), out);
    for value in values {
        encode_value(value, depth + 1, nodes, out)?;
    }
    Ok(())
}

fn encode_object(
    fields: &Map<String, Value>,
    depth: usize,
    nodes: &mut usize,
    out: &mut Vec<u8>,
) -> Result<(), ChannelError> {
    if fields.len() > MAX_COLLECTION {
        return Err(ChannelError::ObjectTooLarge);
    }
    out.push(OBJECT);
    put_len(fields.len(), out);
    for (key, value) in fields {
        put_text(key, out)?;
        encode_value(value, depth + 1, nodes, out)?;
    }
    Ok(())
}

fn put_len(len: usize, out: &mut Vec<u8>) {
    out.extend_from_slice(&(len as u16).to_le_bytes());
}

fn put_text(text: &str, out: &mut Vec<u8>) -> Result<(), ChannelError> {
    if text.len() > MAX_STRING_BYTES {
        return Err(ChannelError::StringTooLong);
    }
    put_len(text.len(), out);
    out.extend_from_slice(text.as_bytes());
    Ok(())
}

pub fn decode(bytes: &[u8]) -> Result<Value, ChannelError> {
    if bytes.len() > MAX_CHANNEL_BYTES {
        return Err(ChannelError::MessageTooLarge);
    }
    let mut cursor = Cursor { bytes, pos: 0 };
    let mut nodes = 0;
    let value = cursor.value(0, &mut nodes)?;
    if cursor.pos != bytes.len() {
        return Err(ChannelError::TrailingBytes);
    }
    Ok(value)
}

struct Cursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl Cursor<'_> {
    fn value(&mut self, depth: usize, nodes: &mut usize) -> Result<Value, ChannelError> {
        if depth > MAX_DEPTH {
            return Err(ChannelError::NestingTooDeep);
        }
        *nodes += 1;
        if *nodes > MAX_NODES {
            return Err(ChannelError::TooManyValues);
        }
        match self.byte()? {
            NULL => Ok(Value::Null),
            FALSE => Ok(Value::Bool(false)),
            TRUE => Ok(Value::Bool(true)),
            NUMBER => self.number(),
            STRING => Ok(Value::String(self.text()?)),
            ARRAY => self.array(depth, nodes),
            OBJECT => self.object(depth, nodes),
            _ => Err(ChannelError::UnknownTag),
        }
    }

    fn number(&mut self) -> Result<Value, ChannelError> {
        let bytes: [u8; 8] = self.take(8)?.try_into().expect("bounded slice");
        let number = f64::from_le_bytes(bytes);
        if !number.is_finite() {
            return Err(ChannelError::NumberNotFinite);
        }
        Number::from_f64(number)
            .map(Value::Number)
            .ok_or(ChannelError::NumberNotFinite)
    }

    fn array(&mut self, depth: usize, nodes: &mut usize) -> Result<Value, ChannelError> {
        let len = self.len()?;
        if len > MAX_COLLECTION {
            return Err(ChannelError::ArrayTooLong);
        }
        let mut values = Vec::with_capacity(len);
        for _ in 0..len {
            values.push(self.value(depth + 1, nodes)?);
        }
        Ok(Value::Array(values))
    }

    fn object(&mut self, depth: usize, nodes: &mut usize) -> Result<Value, ChannelError> {
        let len = self.len()?;
        if len > MAX_COLLECTION {
            return Err(ChannelError::ObjectTooLarge);
        }
        let mut fields = Map::new();
        for _ in 0..len {
            let key = self.text()?;
            if fields.contains_key(&key) {
                return Err(ChannelError::DuplicateField);
            }
            fields.insert(key, self.value(depth + 1, nodes)?);
        }
        Ok(Value::Object(fields))
    }

    fn byte(&mut self) -> Result<u8, ChannelError> {
        Ok(*self.take(1)?.first().expect("one-byte slice"))
    }

    fn len(&mut self) -> Result<usize, ChannelError> {
        let bytes: [u8; 2] = self.take(2)?.try_into().expect("bounded slice");
        Ok(u16::from_le_bytes(bytes) as usize)
    }

    fn text(&mut self) -> Result<String, ChannelError> {
        let len = self.len()?;
        if len > MAX_STRING_BYTES {
            return Err(ChannelError::StringTooLong);
        }
        std::str::from_utf8(self.take(len)?)
            .map(str::to_owned)
            .map_err(|_| ChannelError::InvalidUtf8)
    }

    fn take(&mut self, len: usize) -> Result<&[u8], ChannelError> {
        let end = self
            .pos
            .checked_add(len)
            .filter(|end| *end <= self.bytes.len())
            .ok_or(ChannelError::Truncated)?;
        let value = &self.bytes[self.pos..end];
        self.pos = end;
        Ok(value)
    }
}
