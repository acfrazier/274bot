use mlua::{MultiValue, Value};

use super::constants::MAX_LOG_BYTES_PER_ENTRY;

/// The VM would convert the string argument of a numeric conversion to a
/// number, once for each such conversion of the call (ADR 0023 item 26).
const NUMERIC_STRING: &str = "string.format: string is not allowed for a numeric argument";

/// The scan position of one format string: the byte index, the next
/// argument, and the accumulated string-argument bytes.
struct FormatScan {
    index: usize,
    argument: usize,
    total: usize,
}

pub(super) fn validate_format_arguments(values: &MultiValue) -> Result<(), &'static str> {
    let Some(Value::String(format)) = values.front() else {
        return Ok(());
    };
    let format = format.as_bytes();
    let format = format.as_ref();
    if format.len() > 1024 {
        return Err("string.format: format exceeds N_f (1024 bytes)");
    }
    let mut scan = FormatScan {
        index: 0,
        argument: 1,
        total: 0,
    };
    while scan.index < format.len() {
        if format[scan.index] != b'%' {
            scan.index += 1;
            continue;
        }
        scan.index += 1;
        scan_one(format, values, &mut scan)?;
    }
    check_total(&scan)
}

fn scan_one(format: &[u8], values: &MultiValue, scan: &mut FormatScan) -> Result<(), &'static str> {
    let Some(&current) = format.get(scan.index) else {
        scan.index = format.len();
        return Ok(());
    };
    if current == b'%' {
        scan.index += 1;
        return Ok(());
    }
    if current == b'*' {
        scan_star(values, scan);
        return check_total(scan);
    }
    scan_width(format, values, scan, current)?;
    check_total(scan)
}

fn scan_width(
    format: &[u8],
    values: &MultiValue,
    scan: &mut FormatScan,
    current: u8,
) -> Result<(), &'static str> {
    let Some(current) = scan_flags(format, scan, current) else {
        return Ok(());
    };
    let Some(current) = scan_digits(format, scan, current) else {
        return Ok(());
    };
    let current = if current == b'.' {
        let Some(current) = scan_precision(format, scan) else {
            return Ok(());
        };
        current
    } else {
        current
    };
    if current == b's' || current == b'q' {
        scan_string_total(values, scan);
    } else if numeric_conversion(current) {
        if let Some(Value::String(_)) = values.get(scan.argument) {
            return Err(NUMERIC_STRING);
        }
    }
    if scan.index < format.len() {
        scan.index += 1;
    }
    scan.argument = scan.argument.saturating_add(1);
    Ok(())
}

/// The conversions of the pinned VM that convert their argument to a number
/// (`VM/src/lstrlib.cpp:1002-1041`).
fn numeric_conversion(conversion: u8) -> bool {
    matches!(
        conversion,
        b'c' | b'd' | b'i' | b'o' | b'u' | b'x' | b'X' | b'e' | b'E' | b'f' | b'g' | b'G'
    )
}

fn scan_flags(format: &[u8], scan: &mut FormatScan, mut current: u8) -> Option<u8> {
    while matches!(current, b'-' | b'+' | b' ' | b'#' | b'0') {
        scan.index += 1;
        current = *format.get(scan.index)?;
    }
    Some(current)
}

fn scan_digits(format: &[u8], scan: &mut FormatScan, mut current: u8) -> Option<u8> {
    while current.is_ascii_digit() {
        scan.index += 1;
        current = *format.get(scan.index)?;
    }
    Some(current)
}

fn scan_precision(format: &[u8], scan: &mut FormatScan) -> Option<u8> {
    scan.index += 1;
    let next = *format.get(scan.index)?;
    scan_digits(format, scan, next)
}

fn scan_star(values: &MultiValue, scan: &mut FormatScan) {
    scan_string_total(values, scan);
    scan.argument = scan.argument.saturating_add(1);
    scan.index += 1;
}

fn scan_string_total(values: &MultiValue, scan: &mut FormatScan) {
    if let Some(Value::String(value)) = values.get(scan.argument) {
        scan.total = scan.total.saturating_add(value.as_bytes().len());
    }
}

fn check_total(scan: &FormatScan) -> Result<(), &'static str> {
    if scan.total > MAX_LOG_BYTES_PER_ENTRY * 4 {
        return Err("string.format: string arguments exceed N_a (262144 bytes)");
    }
    Ok(())
}
