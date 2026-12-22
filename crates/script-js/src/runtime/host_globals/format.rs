use super::*;

/// Format the arguments from `first` on as one console message: `%`
/// substitutions of a leading format string, then the rest space-separated.
pub(super) fn format_args<'s>(scope: &Scope<'s>, args: &CallArgs<'s>, first: usize) -> String {
    let mut out = String::new();
    let mut next = first;
    if args.len() > first + 1 {
        if let Some(format) = args.get(scope, first).as_rust_string() {
            next = expand_format(scope, args, &format, first + 1, &mut out);
        }
    }
    for index in next..args.len() {
        if !out.is_empty() || index > first {
            out.push(' ');
        }
        let arg = args.get(scope, index);
        if let Some(text) = arg.as_rust_string() {
            out.push_str(&text);
        } else {
            inspect::value(scope, arg, &mut out);
        }
    }
    out
}

/// Expand the `%` directives of `format`, consuming arguments from `next` on; returns the
/// index of the first argument no directive consumed.
fn expand_format<'s>(
    scope: &Scope<'s>,
    args: &CallArgs<'s>,
    format: &str,
    mut next: usize,
    out: &mut String,
) -> usize {
    let mut chars = format.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        let Some(&spec) = chars.peek() else {
            out.push('%');
            break;
        };
        if spec == '%' {
            chars.next();
            out.push('%');
            continue;
        }
        if !matches!(spec, 's' | 'd' | 'i' | 'f' | 'o' | 'O' | 'c') || next >= args.len() {
            out.push('%');
            continue;
        }
        chars.next();
        let arg = args.get(scope, next);
        next += 1;
        format_directive(scope, spec, arg, out);
    }
    next
}

/// One argument rendered for the directive `spec`.
fn format_directive<'s>(scope: &Scope<'s>, spec: char, arg: Val<'s>, out: &mut String) {
    match spec {
        's' if arg.is_object() => inspect::value(scope, arg, out),
        's' => out.push_str(&inspect::primitive(scope, arg)),
        'd' | 'i' if arg.is_big_int() => out.push_str(&inspect::primitive(scope, arg)),
        'd' | 'i' | 'f' => out.push_str(&format_number(scope, spec, arg)),
        'o' | 'O' => inspect::value(scope, arg, out),
        _ => {}
    }
}

/// `%d`, `%i` and `%f` of `arg`: `%d` and `%i` truncate toward zero.
fn format_number<'s>(scope: &Scope<'s>, spec: char, arg: Val<'s>) -> String {
    let number = if arg.is_number() {
        arg.as_f64().unwrap_or(f64::NAN)
    } else if spec == 'f' && arg.is_string() {
        leading_float(&arg.as_rust_string().unwrap_or_default())
    } else {
        f64::NAN
    };
    let number = if spec == 'f' { number } else { number.trunc() };
    inspect::primitive(scope, scope.num(number))
}

/// `parseFloat` of `text`: the longest leading decimal literal, else `NaN`.
pub(super) fn leading_float(text: &str) -> f64 {
    let text = text.trim_start();
    let (sign, digits) = match text.as_bytes().first() {
        Some(b'-') => (-1.0, &text[1..]),
        Some(b'+') => (1.0, &text[1..]),
        _ => (1.0, text),
    };
    if digits.starts_with("Infinity") {
        return sign * f64::INFINITY;
    }
    let bytes = digits.as_bytes();
    let whole = digit_run(bytes, 0);
    let mut end = whole;
    let mut fraction = 0;
    if bytes.get(end) == Some(&b'.') {
        fraction = digit_run(bytes, end + 1);
        if whole + fraction > 0 {
            end += 1 + fraction;
        }
    }
    if whole + fraction == 0 {
        return f64::NAN;
    }
    if matches!(bytes.get(end), Some(b'e' | b'E')) {
        let sign_len = usize::from(matches!(bytes.get(end + 1), Some(b'+' | b'-')));
        let exponent = digit_run(bytes, end + 1 + sign_len);
        if exponent > 0 {
            end += 1 + sign_len + exponent;
        }
    }
    sign * digits[..end].parse::<f64>().unwrap_or(f64::NAN)
}

/// The count of ASCII digits in `bytes` from index `from` on.
fn digit_run(bytes: &[u8], from: usize) -> usize {
    bytes[from..]
        .iter()
        .take_while(|b| b.is_ascii_digit())
        .count()
}
