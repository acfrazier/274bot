//! Render JS values for the console without running script code: property
//! values come from own data descriptors, accessors print as `[Getter]`.

use super::{slot, HostGlobals};
use crate::js_engine::{FnVal, Obj, RootObj, Scope, Val};

/// Capture the original intrinsics before any script can replace them. The
/// descriptor helper distinguishes a missing property from an accessor without
/// reading the property itself. Collection iterators are advanced only up to
/// the display limit, never through a user-supplied iterator.
const INTRINSICS: &str = r#"(() => {
  const {getOwnPropertyDescriptor: desc, getPrototypeOf: proto, hasOwn} = Object;
  const getter = (obj, key) => desc(obj, key).get;
  const typed = proto(Uint8Array.prototype);
  const tag = Symbol.toStringTag;
  const regexpSource = Function.call.bind(getter(RegExp.prototype, 'source'));
  const flags = [];
  for (const [key, flag] of [['hasIndices', 'd'], ['global', 'g'], ['ignoreCase', 'i'],
      ['multiline', 'm'], ['dotAll', 's'], ['unicode', 'u'], ['unicodeSets', 'v'], ['sticky', 'y']]) {
    const d = desc(RegExp.prototype, key);
    if (d) flags.push([Function.call.bind(d.get), flag]);
  }
  const objectString = Function.call.bind(Object.prototype.toString);
  const isView = ArrayBuffer.isView;
  const typedName = Function.call.bind(getter(typed, tag));
  return {
    string: String,
    descriptor(obj, key) {
      const d = desc(obj, key);
      return !d || hasOwn(d, 'value') ? d : null;
    },
    kind(obj) {
      if (isView(obj)) return typedName(obj);
      if (!(tag in obj)) return objectString(obj);
      for (let p = obj; p; p = proto(p)) {
        const d = desc(p, tag);
        if (d) return hasOwn(d, 'value') ? d.value : undefined;
      }
    },
    date: Date.prototype.getTime,
    number: Number.prototype.valueOf,
    boolean: Boolean.prototype.valueOf,
    bigint: BigInt.prototype.valueOf,
    text: String.prototype.valueOf,
    regexp() {
      let result = '/' + regexpSource(this) + '/';
      for (let i = 0; i < flags.length; i++) {
        if (flags[i][0](this)) result += flags[i][1];
      }
      return result;
    },
    typedLength: getter(typed, 'length'),
    mapSize: getter(Map.prototype, 'size'),
    setSize: getter(Set.prototype, 'size'),
    mapEntries: Map.prototype.entries,
    setValues: Set.prototype.values,
    mapNext: proto(new Map().entries()).next,
    setNext: proto(new Set().values()).next,
  };
})()"#;

pub(super) fn install(scope: &mut Scope<'_>) -> Result<RootObj, String> {
    let methods = scope
        .eval(INTRINSICS)
        .map_err(|_| "console: inspection intrinsics")?
        .as_obj()
        .ok_or("console: inspection intrinsics")?;
    Ok(RootObj::new(scope, methods))
}

/// Deepest nesting printed; deeper objects print as `[Object]`.
const MAX_DEPTH: usize = 4;
/// Most elements or properties printed per object.
const MAX_ITEMS: usize = 100;
/// Most bytes one value may render to.
const MAX_OUTPUT: usize = 64 * 1024;
/// A rendered object longer than this breaks across lines.
const LINE_WIDTH: usize = 80;

/// A primitive as JS `String()` gives it (`-0` kept).
pub(super) fn primitive<'js>(scope: &Scope<'js>, value: Val<'js>) -> String {
    if value
        .as_f64()
        .is_some_and(|n| n == 0.0 && n.is_sign_negative())
    {
        return "-0".to_string();
    }
    let bigint = value.is_big_int();
    let mut text = slot::<HostGlobals>(scope)
        .and_then(|globals| globals.inspect.open(scope))
        .and_then(|methods| methods.get(scope, "string").ok())
        .and_then(|string| string.as_fn())
        .and_then(|string| string.call(scope, scope.undefined(), &[value]).ok())
        .and_then(|value| value.as_rust_string())
        .unwrap_or_default();
    if bigint {
        text.push('n');
    }
    text
}

pub(super) fn value<'js>(scope: &Scope<'js>, value: Val<'js>, out: &mut String) {
    let Some(methods) = slot::<HostGlobals>(scope).and_then(|globals| globals.inspect.open(scope))
    else {
        return;
    };
    let mut inspector = Inspector {
        scope,
        methods,
        seen: Vec::new(),
        remaining: MAX_OUTPUT,
    };
    inspector.render(value, out);
}

/// `Date.prototype.toISOString` of a time value, without calling it.
fn iso_date(time: f64) -> String {
    const DAY_MS: f64 = 86_400_000.0;
    if !time.is_finite() {
        return "Invalid Date".to_string();
    }
    let days = (time / DAY_MS).floor();
    let in_day = (time - days * DAY_MS) as u32;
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
    more: usize,
}

struct Inspector<'a, 'js> {
    scope: &'a Scope<'js>,
    methods: Obj<'js>,
    seen: Vec<Obj<'js>>,
    remaining: usize,
}

impl<'js> Inspector<'_, 'js> {
    fn method(&self, key: &str) -> Option<FnVal<'js>> {
        self.methods.get(self.scope, key).ok()?.as_fn()
    }

    fn read(&self, key: &str, receiver: &Obj<'js>) -> Option<Val<'js>> {
        self.method(key)?
            .call(self.scope, receiver.as_val(), &[])
            .ok()
    }

    fn render(&mut self, mut value: Val<'js>, out: &mut String) {
        if self.remaining == 0 {
            return;
        }
        while value.is_proxy() {
            let Some(target) = value.proxy_target() else {
                return out.push_str("[Proxy]");
            };
            value = target;
        }
        let start = out.len();
        let budget = self.remaining;
        if let Some(text) = value.as_rust_string() {
            quoted(&text, out);
        } else if let Some(object) = value.as_obj() {
            self.render_object(&value, object, out);
        } else {
            out.push_str(&primitive(self.scope, value));
        }
        self.remaining = budget.saturating_sub(out.len() - start);
    }

    fn render_object(&mut self, value: &Val<'js>, object: Obj<'js>, out: &mut String) {
        if value.is_function() {
            let name = self.own_text(&object, "name").unwrap_or_default();
            if name.is_empty() {
                return out.push_str("[Function (anonymous)]");
            }
            return out.push_str(&format!("[Function: {name}]"));
        }
        if value.is_error() {
            return out.push_str(&self.error_text(&object));
        }
        if value.is_promise() {
            return out.push_str("Promise {}");
        }
        let array = value.as_arr();
        let kind = if array.is_none() && !has_proxy_prototype(&object) {
            self.method("kind")
                .and_then(|f| {
                    f.call(
                        self.scope,
                        self.scope.undefined(),
                        std::slice::from_ref(value),
                    )
                    .ok()
                })
                .and_then(|value| value.as_rust_string())
                .unwrap_or_default()
        } else {
            String::new()
        };
        if let Some(text) = self.leaf_text(&object, &kind) {
            return out.push_str(&text);
        }
        if self.seen.iter().any(|old| old.strict_equals(&object)) {
            return out.push_str("[Circular]");
        }
        let depth = self.seen.len();
        if depth >= MAX_DEPTH {
            return out.push_str(if array.is_some() {
                "[Array]"
            } else {
                "[Object]"
            });
        }
        self.seen.push(object.clone());
        let listing = if let Some(array) = array {
            self.indexed_listing(&object, array.len(), None)
        } else if let Some(length) = kind
            .ends_with("Array")
            .then(|| self.read("typedLength", &object))
            .flatten()
            .and_then(|n| n.as_f64())
        {
            self.indexed_listing(&object, length as usize, Some(&kind))
        } else {
            let mut listing = match kind.as_str() {
                "Map" => self.collection_listing(&object, true),
                "Set" => self.collection_listing(&object, false),
                _ => None,
            }
            .unwrap_or_else(|| self.plain_listing(&object));
            self.append_own_keys(&object, &mut listing);
            listing
        };
        self.seen.pop();
        write_listing(out, listing, depth);
    }

    fn leaf_text(&self, object: &Obj<'js>, kind: &str) -> Option<String> {
        let method = match kind {
            "[object Date]" => return Some(iso_date(self.read("date", object)?.as_f64()?)),
            "[object RegExp]" => "regexp",
            "[object String]" => "text",
            "[object Number]" => "number",
            "[object Boolean]" => "boolean",
            "BigInt" | "[object BigInt]" => "bigint",
            _ => return None,
        };
        let raw = self.read(method, object)?;
        self.method("string")?
            .call(self.scope, self.scope.undefined(), &[raw])
            .ok()?
            .as_rust_string()
    }

    fn error_text(&self, object: &Obj<'js>) -> String {
        let stack = self.own_text(object, "stack").unwrap_or_default();
        if !stack.is_empty() && !stack.trim_start().starts_with("at ") {
            return stack;
        }
        let mut text = self
            .own_text(object, "name")
            .or_else(|| self.constructor_name(object))
            .unwrap_or_else(|| "Error".to_string());
        if let Some(message) = self.own_text(object, "message").filter(|s| !s.is_empty()) {
            text.push_str(": ");
            text.push_str(&message);
        }
        if !stack.is_empty() {
            text.push('\n');
            text.push_str(stack.trim_end());
        }
        text
    }

    fn constructor_name(&self, object: &Obj<'js>) -> Option<String> {
        let proto = object.get_prototype()?;
        let Own::Value(ctor) = self.own_data(&proto, "constructor") else {
            return None;
        };
        self.own_text(&ctor.as_obj()?, "name")
    }

    fn plain_listing(&self, object: &Obj<'js>) -> Listing {
        let name = self.constructor_name(object).unwrap_or_default();
        Listing {
            prefix: match name.as_str() {
                "" | "Object" => String::new(),
                _ => format!("{name} "),
            },
            open: '{',
            close: '}',
            entries: Vec::new(),
            more: 0,
        }
    }

    fn indexed_listing(
        &mut self,
        object: &Obj<'js>,
        length: usize,
        typed: Option<&str>,
    ) -> Listing {
        let mut entries = Vec::new();
        for index in 0..length.min(MAX_ITEMS) {
            if self.remaining == 0 {
                break;
            }
            let mut entry = String::new();
            if typed.is_some() {
                if let Ok(item) = object.get_index(self.scope, index as u32) {
                    entry = primitive(self.scope, item);
                }
            } else {
                self.render_property(object, &index.to_string(), "<empty>", &mut entry);
            }
            entries.push(entry);
        }
        Listing {
            prefix: typed
                .map(|name| format!("{name}({length}) "))
                .unwrap_or_default(),
            open: '[',
            close: ']',
            more: length - entries.len(),
            entries,
        }
    }

    fn collection_listing(&mut self, object: &Obj<'js>, map: bool) -> Option<Listing> {
        let (name, size, iter, next) = if map {
            ("Map", "mapSize", "mapEntries", "mapNext")
        } else {
            ("Set", "setSize", "setValues", "setNext")
        };
        let length = self.read(size, object)?.as_f64()? as usize;
        let iter = self.read(iter, object)?;
        let next = self.method(next)?;
        let mut entries = Vec::new();
        for _ in 0..length.min(MAX_ITEMS) {
            if self.remaining == 0 {
                break;
            }
            let result = next.call(self.scope, iter.clone(), &[]).ok()?.as_obj()?;
            let item = result.get(self.scope, "value").ok()?;
            let mut entry = String::new();
            if map {
                let pair = item.as_arr()?;
                self.render(pair.get(self.scope, 0).ok()?, &mut entry);
                entry.push_str(" => ");
                self.render(pair.get(self.scope, 1).ok()?, &mut entry);
            } else {
                self.render(item, &mut entry);
            }
            entries.push(entry);
        }
        Some(Listing {
            prefix: format!("{name}({length}) "),
            open: '{',
            close: '}',
            more: length - entries.len(),
            entries,
        })
    }

    fn append_own_keys(&mut self, object: &Obj<'js>, listing: &mut Listing) {
        let Ok(keys) = object.own_enumerable_keys(self.scope) else {
            return;
        };
        let mut remaining = keys.len();
        for key in keys.into_iter().take(MAX_ITEMS) {
            if self.remaining == 0 {
                break;
            }
            let mut entry = format!("{key}: ");
            self.render_property(object, &key, "undefined", &mut entry);
            listing.entries.push(entry);
            remaining -= 1;
        }
        listing.more += remaining;
    }

    fn render_property(&mut self, object: &Obj<'js>, key: &str, absent: &str, out: &mut String) {
        match self.own_data(object, key) {
            Own::Value(item) => self.render(item, out),
            Own::Accessor => out.push_str("[Getter]"),
            Own::Absent => out.push_str(absent),
        }
    }

    fn own_text(&self, obj: &Obj<'js>, key: &str) -> Option<String> {
        match self.own_data(obj, key) {
            Own::Value(item) => item.as_rust_string(),
            _ => None,
        }
    }

    fn own_data(&self, obj: &Obj<'js>, key: &str) -> Own<'js> {
        if obj.as_val().is_proxy() {
            return Own::Absent;
        }
        let descriptor = self.method("descriptor").and_then(|get| {
            let key = self.scope.string(key).ok()?;
            get.call(self.scope, self.scope.undefined(), &[obj.as_val(), key])
                .ok()
        });
        match descriptor {
            Some(d) if d.is_null() => Own::Accessor,
            Some(d) => d
                .as_obj()
                .and_then(|d| d.get(self.scope, "value").ok())
                .map_or(Own::Absent, Own::Value),
            None => Own::Absent,
        }
    }
}

/// `Object.prototype.toString` can reach a proxy's traps through an inherited
/// `Symbol.toStringTag`. Do not enter script code to classify such an object.
fn has_proxy_prototype(object: &Obj<'_>) -> bool {
    let mut next = object.get_prototype();
    while let Some(proto) = next {
        if proto.as_val().is_proxy() {
            return true;
        }
        next = proto.get_prototype();
    }
    false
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

enum Own<'js> {
    Value(Val<'js>),
    Accessor,
    Absent,
}
