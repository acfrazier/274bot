//! The reference number and duration formatters the paint strings use. Each
//! mirrors the JS behavior it stands in for, including NaN and Infinity.

/// `fmtXpHr` from the reference `paintLogic.ts`.
pub(super) fn fmt_xp_hr(gained: f64, mins: f64) -> String {
    if mins <= 0.5 {
        return "\u{2014}".to_string();
    }
    format!("{}k", to_fixed1(((gained / mins) * 60.0) / 1000.0))
}

/// `fmtDuration` from the reference: `H:MM:SS` over whole seconds, never
/// negative. Non-finite input reproduces JS number formatting, so a degenerate
/// rate reads exactly as it did there.
pub(super) fn fmt_duration(mins: f64) -> String {
    let t = if mins.is_nan() {
        f64::NAN
    } else {
        (mins * 60.0).floor().max(0.0)
    };
    let hours = js_number((t / 3600.0).floor());
    let minutes = pad2(((t % 3600.0) / 60.0).floor());
    let seconds = pad2(t % 60.0);
    format!("{hours}:{minutes}:{seconds}")
}

/// `String(Math.floor(x)).padStart(2, '0')`.
fn pad2(x: f64) -> String {
    let text = js_number(x);
    if text.len() >= 2 {
        text
    } else {
        format!("0{text}")
    }
}

/// JS `String(n)`: `NaN` / `Infinity` spell out, an integral value in the
/// exact integer range prints as an integer, and anything else keeps the
/// shortest round-tripping repr.
pub(super) fn js_number(v: f64) -> String {
    if v.is_nan() {
        return "NaN".to_string();
    }
    if v.is_infinite() {
        return if v > 0.0 { "Infinity" } else { "-Infinity" }.to_string();
    }
    if v.fract() == 0.0 && v.abs() < 9_007_199_254_740_992.0 {
        format!("{}", v as i64)
    } else {
        format!("{v}")
    }
}

/// JS `Number.prototype.toFixed(1)`: the correctly rounded tenth, except at an
/// exact decimal tie (`odd / 4`), where JS rounds away from zero and Rust's
/// own formatting would round to even.
fn to_fixed1(x: f64) -> String {
    if x.is_nan() {
        return "NaN".to_string();
    }
    if x.is_infinite() {
        return if x > 0.0 { "Infinity" } else { "-Infinity" }.to_string();
    }
    let magnitude = x.abs();
    let quarters = magnitude * 4.0;
    let tie = quarters.is_finite()
        && quarters < 9_007_199_254_740_992.0
        && quarters.fract() == 0.0
        && (quarters as i64) % 2 != 0;
    let body = if tie {
        let tenths = (magnitude * 10.0 + 0.5) as i64;
        format!("{}.{}", tenths / 10, tenths % 10)
    } else {
        format!("{magnitude:.1}")
    };
    if x < 0.0 {
        format!("-{body}")
    } else {
        body
    }
}

/// JS `Number.prototype.toLocaleString()` in the isolate's locale: thousands
/// separators and up to three fraction digits.
pub(super) fn fmt_locale(v: f64) -> String {
    if !v.is_finite() {
        return js_number(v);
    }
    let magnitude = v.abs();
    let rounded = if magnitude < 1e15 {
        (magnitude * 1000.0).round() / 1000.0
    } else {
        magnitude
    };
    let whole = rounded.trunc();
    let mut out = fmt_grouped(whole as i64);
    let fraction = format!("{:.3}", rounded - whole);
    let fraction = fraction[1..].trim_end_matches('0');
    if fraction.len() > 1 {
        out.push_str(fraction);
    }
    if v < 0.0 {
        format!("-{out}")
    } else {
        out
    }
}

fn fmt_grouped(n: i64) -> String {
    let s = n.max(0).to_string();
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (bytes.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// JS `Math.max` / `Math.min`: `NaN` propagates instead of being dropped, so
/// the frozen formatters' NaN branches are reached.
pub(super) fn js_max(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if a > b {
        a
    } else {
        b
    }
}

pub(super) fn js_min(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if a < b {
        a
    } else {
        b
    }
}
