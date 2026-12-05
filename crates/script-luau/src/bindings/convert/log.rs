use mlua::{MultiValue, Value};

use super::values::{refuse, Refusal};

const MAX_LOG_LINE_BYTES: usize = 4 * 1024;
const MAX_LOG_ARGS: usize = 256;
const STOP_REASON_MAX_BYTES: usize = 256;

/// One log line: the values joined by tabs, at most 4096 bytes.
pub(crate) fn log_line(values: &MultiValue) -> Result<String, Refusal> {
    if values.len() > MAX_LOG_ARGS {
        return Err(Refusal::Run("log argument count exceeds 256"));
    }
    let mut line = LogLine::with_capacity(MAX_LOG_LINE_BYTES.min(128));
    for (index, value) in values.iter().enumerate() {
        if index > 0 {
            line.append("\t")?;
        }
        append_value(&mut line, value)?;
    }
    Ok(line.into_line())
}

fn append_value(line: &mut LogLine, value: &Value) -> Result<(), Refusal> {
    match value {
        Value::Nil => line.append("nil")?,
        Value::Boolean(flag) => line.append(if *flag { "true" } else { "false" })?,
        Value::Integer(number) => line.append(&number.to_string())?,
        Value::Number(number) => line.append(&number.to_string())?,
        Value::String(text) => line.append_bytes(&text.as_bytes())?,
        _ => return append_other(line, value),
    }
    Ok(())
}

fn append_other(line: &mut LogLine, value: &Value) -> Result<(), Refusal> {
    match value {
        Value::Table(_) => line.append("<table>")?,
        Value::Function(_) => line.append("<function>")?,
        Value::Thread(_) => line.append("<thread>")?,
        Value::UserData(_) => line.append("<userdata>")?,
        _ => line.append("<value>")?,
    }
    Ok(())
}

/// A log line that refuses text past its bound.
struct LogLine {
    value: String,
}

impl LogLine {
    fn with_capacity(capacity: usize) -> Self {
        Self {
            value: String::with_capacity(capacity),
        }
    }

    fn append(&mut self, text: &str) -> Result<(), Refusal> {
        if self.value.len().saturating_add(text.len()) > MAX_LOG_LINE_BYTES {
            return Err(Refusal::Run("log line exceeds 4096 bytes"));
        }
        self.value += text;
        Ok(())
    }

    fn append_bytes(&mut self, bytes: &[u8]) -> Result<(), Refusal> {
        if bytes.len() > MAX_LOG_LINE_BYTES {
            return Err(Refusal::Run("log line exceeds 4096 bytes"));
        }
        self.append(&String::from_utf8_lossy(bytes))
    }

    fn into_line(self) -> String {
        self.value
    }
}

/// The optional reason of `api.stop`, cut to 256 bytes at a UTF-8 boundary.
pub(crate) fn stop_reason(value: &Value) -> Result<String, Refusal> {
    match value {
        Value::Nil => Ok(String::from("stopped")),
        Value::String(text) => match text.to_str() {
            Ok(reason) => Ok(bounded_reason(&reason)),
            Err(_) => Err(refuse("reason", "UTF-8 text")),
        },
        _ => Err(refuse("reason", "a string or nil")),
    }
}

fn bounded_reason(reason: &str) -> String {
    let prefix = &reason.as_bytes()[..reason.len().min(STOP_REASON_MAX_BYTES)];
    match std::str::from_utf8(prefix) {
        Ok(text) => String::from(text),
        Err(error) => String::from(&reason[..error.valid_up_to()]),
    }
}
