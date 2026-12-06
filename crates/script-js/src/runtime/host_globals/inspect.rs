//! Render JS values for the console without running script code: property
//! values come from own data descriptors, accessors print as `[Getter]`.
/// Deepest nesting printed; deeper objects print as `[Object]`.
const MAX_DEPTH: usize = 4;
/// Most elements or properties printed per object.
const MAX_ITEMS: u32 = 100;
/// Most bytes one value may render to.
const MAX_OUTPUT: usize = 64 * 1024;
/// A rendered object longer than this breaks across lines.
const LINE_WIDTH: usize = 80;

/// A primitive as JS `String()` gives it (`-0` kept).
pub(super) fn primitive(scope: &mut v8::PinScope, value: v8::Local<v8::Value>) -> String {
    if value.is_symbol() {
        let description = v8::Local::<v8::Symbol>::try_from(value)
            .ok()
            .and_then(|symbol| symbol.description(scope).to_string(scope))
            .map(|text| text.to_rust_string_lossy(scope))
            .filter(|text| text != "undefined")
            .unwrap_or_default();
        return format!("Symbol({description})");
    }
    if value.is_number() && value.number_value(scope) == Some(0.0) {
        let negative = value.number_value(scope).is_some_and(f64::is_sign_negative);
        return if negative { "-0" } else { "0" }.to_string();
    }
    if value.is_big_int() {
        return format!("{}n", value.to_rust_string_lossy(scope));
    }
    value.to_rust_string_lossy(scope)
}

pub(super) fn value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    out: &mut String,
) {
    // A proxy trap or a getter must not turn a log line into a throw.
    v8::tc_scope!(let tc, scope);
    let mut seen = Vec::new();
    let start = out.len();
    render(tc, value, 0, &mut seen, out, start);
    if tc.has_caught() && !tc.has_terminated() {
        tc.reset();
    }
}

/// `Date.prototype.toISOString` of a time value, without calling it.
fn iso_date(time: f64) -> String {
    const DAY_MS: f64 = 86_400_000.0;
    if !time.is_finite() {
        return "Invalid Date".to_string();
    }
    let days = (time / DAY_MS).floor();
    let in_day = (time - days * DAY_MS) as u32;
    // Days since 1970-01-01 to a proleptic Gregorian date (civil-from-days).
    let shifted = days as i64 + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    let year = match year {
        0..=9999 => format!("{year:04}"),
        _ if year < 0 => format!("-{:06}", -year),
        _ => format!("+{year:06}"),
    };
    format!(
        "{year}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        in_day / 3_600_000,
        in_day / 60_000 % 60,
        in_day / 1_000 % 60,
        in_day % 1_000
    )
}

fn quoted(text: &str, out: &mut String) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// One container's rendered entries before layout: its name prefix, its brackets and the
/// entries it lists, with the count of entries past `MAX_ITEMS` left over.
struct Listing {
    prefix: String,
    open: char,
    close: char,
    entries: Vec<String>,
    more: u32,
}

fn render<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    depth: usize,
    seen: &mut Vec<v8::Local<'s, v8::Object>>,
    out: &mut String,
    start: usize,
) {
    if out.len() - start > MAX_OUTPUT {
        return;
    }
    if value.is_string() {
        return quoted(&value.to_rust_string_lossy(scope), out);
    }
    let value = unwrap_proxy(scope, value);
    let Ok(object) = v8::Local::<v8::Object>::try_from(value) else {
        return out.push_str(&primitive(scope, value));
    };
    if let Some(text) = leaf_text(scope, value, object, seen, depth) {
        return out.push_str(&text);
    }
    seen.push(object);
    let listing = list_entries(scope, value, object, depth, seen);
    seen.pop();
    write_listing(out, listing, depth);
}

/// A proxy answers through traps; show what it wraps.
fn unwrap_proxy<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> v8::Local<'s, v8::Value> {
    match v8::Local::<v8::Proxy>::try_from(value) {
        Ok(proxy) => proxy.get_target(scope),
        Err(_) => value,
    }
}

/// The text of a value printed without listing its entries, or `None` when it is listed.
fn leaf_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    object: v8::Local<'s, v8::Object>,
    seen: &[v8::Local<'s, v8::Object>],
    depth: usize,
) -> Option<String> {
    if let Some(text) = typed_leaf_text(scope, value, object) {
        return Some(text);
    }
    if seen.contains(&object) {
        return Some("[Circular]".to_string());
    }
    (depth >= MAX_DEPTH).then(|| depth_limit_text(value))
}

fn typed_leaf_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    object: v8::Local<'s, v8::Object>,
) -> Option<String> {
    typed_object_text(scope, value, object).or_else(|| boxed_or_promise_text(scope, value))
}

/// The text of a function, an error or a date, which print by their kind.
fn typed_object_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    object: v8::Local<'s, v8::Object>,
) -> Option<String> {
    if let Ok(function) = v8::Local::<v8::Function>::try_from(value) {
        return Some(function_text(scope, function));
    }
    if value.is_native_error() {
        return Some(error_text(scope, value, object));
    }
    let date = v8::Local::<v8::Date>::try_from(value).ok()?;
    Some(iso_date(date.value_of()))
}

/// The text of a boxed primitive, a regular expression or a promise.
fn boxed_or_promise_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> Option<String> {
    if is_boxed_primitive(value) {
        Some(value.to_rust_string_lossy(scope))
    } else if value.is_promise() {
        Some("Promise {}".to_string())
    } else {
        None
    }
}

/// Regular expressions and boxed primitives print their string form.
fn is_boxed_primitive(value: v8::Local<v8::Value>) -> bool {
    value.is_reg_exp()
        || value.is_number_object()
        || value.is_string_object()
        || value.is_boolean_object()
        || value.is_big_int_object()
}

fn function_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    function: v8::Local<'s, v8::Function>,
) -> String {
    let function_name = function.get_name(scope).to_rust_string_lossy(scope);
    match function_name.as_str() {
        "" => "[Function (anonymous)]".to_string(),
        name => format!("[Function: {name}]"),
    }
}

fn error_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    object: v8::Local<'s, v8::Object>,
) -> String {
    let stack = v8::String::new(scope, "stack")
        .and_then(|key| object.get_real_named_property(scope, key.into()))
        .filter(|stack| stack.is_string());
    match stack {
        Some(stack) => stack.to_rust_string_lossy(scope),
        None => value.to_rust_string_lossy(scope),
    }
}

fn depth_limit_text(value: v8::Local<v8::Value>) -> String {
    if value.is_array() {
        "[Array]".to_string()
    } else {
        "[Object]".to_string()
    }
}

fn list_entries<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    object: v8::Local<'s, v8::Object>,
    depth: usize,
    seen: &mut Vec<v8::Local<'s, v8::Object>>,
) -> Listing {
    let name = object.get_constructor_name().to_rust_string_lossy(scope);
    let mut listing = if let Ok(array) = v8::Local::<v8::Array>::try_from(value) {
        indexed_listing(scope, object, array.length(), depth, seen)
    } else if let Ok(view) = v8::Local::<v8::TypedArray>::try_from(value) {
        typed_listing(scope, object, &name, view.length())
    } else if let Ok(map) = v8::Local::<v8::Map>::try_from(value) {
        map_listing(scope, map, depth, seen)
    } else if let Ok(set) = v8::Local::<v8::Set>::try_from(value) {
        set_listing(scope, set, depth, seen)
    } else {
        plain_listing(&name)
    };
    if !value.is_array() && !value.is_typed_array() {
        append_own_keys(scope, object, depth, seen, &mut listing);
    }
    listing
}

/// The listing of an object that is neither an array, a typed array, a map nor a set.
fn plain_listing(name: &str) -> Listing {
    Listing {
        prefix: match name {
            "Object" => String::new(),
            name => format!("{name} "),
        },
        open: '{',
        close: '}',
        entries: Vec::new(),
        more: 0,
    }
}

fn indexed_listing<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    length: u32,
    depth: usize,
    seen: &mut Vec<v8::Local<'s, v8::Object>>,
) -> Listing {
    let mut entries = Vec::new();
    for index in 0..length.min(MAX_ITEMS) {
        let mut entry = String::new();
        let key = v8::Integer::new_from_unsigned(scope, index).to_string(scope);
        match key.map(|key| own_data(scope, object, key.into())) {
            Some(Own::Value(item)) => render(scope, item, depth + 1, seen, &mut entry, 0),
            Some(Own::Accessor) => entry.push_str("[Getter]"),
            Some(Own::Absent) | None => entry.push_str("<empty>"),
        }
        entries.push(entry);
    }
    Listing {
        prefix: String::new(),
        open: '[',
        close: ']',
        entries,
        more: length.saturating_sub(MAX_ITEMS),
    }
}

fn typed_listing<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    name: &str,
    view_length: usize,
) -> Listing {
    let length = u32::try_from(view_length).unwrap_or(u32::MAX);
    let mut entries = Vec::new();
    for index in 0..length.min(MAX_ITEMS) {
        let item = object
            .get_index(scope, index)
            .map(|item| primitive(scope, item))
            .unwrap_or_default();
        entries.push(item);
    }
    Listing {
        prefix: format!("{name}({view_length}) "),
        open: '[',
        close: ']',
        entries,
        more: length.saturating_sub(MAX_ITEMS),
    }
}

fn map_listing<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    map: v8::Local<'s, v8::Map>,
    depth: usize,
    seen: &mut Vec<v8::Local<'s, v8::Object>>,
) -> Listing {
    let pairs = map.as_array(scope);
    let pair_count = pairs.length() / 2;
    let mut entries = Vec::new();
    for index in 0..pair_count.min(MAX_ITEMS) {
        let mut entry = String::new();
        if let Some(key) = pairs.get_index(scope, index * 2) {
            render(scope, key, depth + 1, seen, &mut entry, 0);
        }
        entry.push_str(" => ");
        if let Some(item) = pairs.get_index(scope, index * 2 + 1) {
            render(scope, item, depth + 1, seen, &mut entry, 0);
        }
        entries.push(entry);
    }
    Listing {
        prefix: format!("Map({}) ", map.size()),
        open: '{',
        close: '}',
        entries,
        more: pair_count.saturating_sub(MAX_ITEMS),
    }
}

fn set_listing<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    set: v8::Local<'s, v8::Set>,
    depth: usize,
    seen: &mut Vec<v8::Local<'s, v8::Object>>,
) -> Listing {
    let items = set.as_array(scope);
    let mut entries = Vec::new();
    for index in 0..items.length().min(MAX_ITEMS) {
        let mut entry = String::new();
        if let Some(item) = items.get_index(scope, index) {
            render(scope, item, depth + 1, seen, &mut entry, 0);
        }
        entries.push(entry);
    }
    Listing {
        prefix: format!("Set({}) ", set.size()),
        open: '{',
        close: '}',
        entries,
        more: items.length().saturating_sub(MAX_ITEMS),
    }
}

fn append_own_keys<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    depth: usize,
    seen: &mut Vec<v8::Local<'s, v8::Object>>,
    listing: &mut Listing,
) {
    let keys = object.get_own_property_names(
        scope,
        v8::GetPropertyNamesArgsBuilder::new()
            .key_conversion(v8::KeyConversionMode::ConvertToString)
            .build(),
    );
    let Some(keys) = keys else {
        return;
    };
    for index in 0..keys.length().min(MAX_ITEMS) {
        if let Some(entry) = own_key_entry(scope, object, keys, index, depth, seen) {
            listing.entries.push(entry);
        }
    }
    listing.more += keys.length().saturating_sub(MAX_ITEMS);
}

fn own_key_entry<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    keys: v8::Local<'s, v8::Array>,
    index: u32,
    depth: usize,
    seen: &mut Vec<v8::Local<'s, v8::Object>>,
) -> Option<String> {
    let key = keys.get_index(scope, index)?;
    let key_name = v8::Local::<v8::Name>::try_from(key).ok()?;
    let mut entry = key.to_rust_string_lossy(scope);
    entry.push_str(": ");
    match own_data(scope, object, key_name) {
        Own::Value(item) => render(scope, item, depth + 1, seen, &mut entry, 0),
        Own::Accessor => entry.push_str("[Getter]"),
        Own::Absent => entry.push_str("undefined"),
    }
    Some(entry)
}

fn write_listing(out: &mut String, listing: Listing, depth: usize) {
    let Listing {
        prefix,
        open,
        close,
        mut entries,
        more,
    } = listing;
    if more > 0 {
        entries.push(format!("... {more} more items"));
    }
    out.push_str(&prefix);
    if entries.is_empty() {
        out.push(open);
        out.push(close);
        return;
    }
    let width: usize = entries.iter().map(|entry| entry.len() + 2).sum();
    if width <= LINE_WIDTH && entries.iter().all(|entry| !entry.contains('\n')) {
        out.push(open);
        out.push(' ');
        out.push_str(&entries.join(", "));
        out.push(' ');
        out.push(close);
    } else {
        write_broken(out, open, close, &entries, depth);
    }
}

fn write_broken(out: &mut String, open: char, close: char, entries: &[String], depth: usize) {
    let indent = "  ".repeat(depth + 1);
    out.push(open);
    for entry in entries {
        out.push('\n');
        out.push_str(&indent);
        out.push_str(&entry.replace('\n', &format!("\n{indent}")));
        out.push(',');
    }
    out.pop();
    out.push('\n');
    out.push_str(&"  ".repeat(depth));
    out.push(close);
}

enum Own<'s> {
    Value(v8::Local<'s, v8::Value>),
    Accessor,
    Absent,
}

/// The own property `key` of `object` from its descriptor: its value
/// when it is a data property, without calling an accessor.
fn own_data<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    key: v8::Local<'s, v8::Name>,
) -> Own<'s> {
    let descriptor = object
        .get_own_property_descriptor(scope, key)
        .and_then(|descriptor| v8::Local::<v8::Object>::try_from(descriptor).ok());
    let Some(descriptor) = descriptor else {
        return Own::Absent;
    };
    let Some(value_key) = v8::String::new(scope, "value") else {
        return Own::Absent;
    };
    match descriptor.has_own_property(scope, value_key.into()) {
        Some(true) => descriptor
            .get(scope, value_key.into())
            .map_or(Own::Absent, Own::Value),
        _ => Own::Accessor,
    }
}
