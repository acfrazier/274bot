use super::consts::const_eq_rhs;
use super::export::take_ident;
use super::records::resolve_string_const_ident;
use super::{find_matching_bracket, scan_quoted, ItemOptionCandidate, ItemOptionSpec};

/// Recognized high-alchemy `options: IDENT` whose sibling RHS is
/// `[prefix, ...items.map(i => i.key)]` and `items` is the FODDER.flatMap
/// / ITEM_DB / Math.floor(cost * 0.6) / sort chain. Unknown maps stay
/// unresolved. Never evaluates TypeScript.
pub(super) fn scan_item_option_spec(ident: &str, file_src: &str) -> Option<ItemOptionSpec> {
    let rhs = const_eq_rhs(file_src, ident)?;
    let (prefix_token, items_ident, sort_keys_by_label) = parse_alch_options_rhs(rhs)?;
    let prefix = match prefix_token {
        AlchPrefix::Quoted(value) => value,
        AlchPrefix::Ident(name) => resolve_string_const_ident(file_src, &name)?,
    };
    if prefix.is_empty() {
        return None;
    }
    let items_rhs = const_eq_rhs(file_src, &items_ident)?;
    let fodder_ident = high_alchemy_fodder_ident(file_src, items_rhs)?;
    let fodder_rhs = const_eq_rhs(file_src, fodder_ident)?;
    let candidates = parse_fodder_candidates(fodder_rhs)?;
    Some(ItemOptionSpec {
        prefix: vec![prefix],
        candidates,
        sort_keys_by_label,
    })
}

enum AlchPrefix {
    Quoted(String),
    Ident(String),
}

/// `[PREFIX, ...ITEMS.map(param => param.key)]` or the frozen sort-wrapper
/// spread `[PREFIX, ...[...ITEMS].sort((a,b)=>a.label.localeCompare(b.label)).map(i=>i.key)]`.
fn parse_alch_options_rhs(rhs: &str) -> Option<(AlchPrefix, String, bool)> {
    let s = rhs.trim_start();
    if !s.starts_with('[') {
        return None;
    }
    let end = find_matching_bracket(s, '[', ']')?;
    let inner = s[1..end].trim_start();
    let (prefix, after_prefix) = parse_alch_prefix(inner)?;
    let after_dots = after_prefix.strip_prefix(',')?.trim_start();
    let after_dots = after_dots.strip_prefix("...")?.trim_start();
    let (items, after_items) = parse_alch_items(after_dots)?;
    let after_items = after_items.trim_start();
    let (sort_keys_by_label, after_sort) = parse_alch_sort_prefix(after_items)?;
    let after_lambda = parse_alch_map_lambda(after_sort)?;
    if !after_lambda.is_empty() {
        return None;
    }
    if !value_expression_complete(&s[end + 1..]) {
        return None;
    }
    Some((prefix, items, sort_keys_by_label))
}

/// The leading `[PREFIX,` element: a quoted string or an identifier.
fn parse_alch_prefix(inner: &str) -> Option<(AlchPrefix, &str)> {
    if let Some((value, n)) = scan_quoted(inner) {
        return Some((AlchPrefix::Quoted(value), inner[n..].trim_start()));
    }
    let (ident, after) = take_ident(inner)?;
    Some((AlchPrefix::Ident(ident.to_string()), after.trim_start()))
}

/// The `...ITEMS` spread element, with or without the frozen `[...ITEMS]`
/// sort-wrapper bracket.
fn parse_alch_items(inner: &str) -> Option<(String, &str)> {
    if inner.starts_with('[') {
        let wrap_end = find_matching_bracket(inner, '[', ']')?;
        let inside = inner[1..wrap_end].trim_start();
        let inside = inside.strip_prefix("...")?.trim_start();
        let (items, after_items) = take_ident(inside)?;
        if !after_items.trim().is_empty() {
            return None;
        }
        return Some((items.to_string(), &inner[wrap_end + 1..]));
    }
    let (items, after) = take_ident(inner)?;
    Some((items.to_string(), after))
}

/// The optional frozen `.sort((a,b)=>a.label.localeCompare(b.label))`
/// wrapper before `.map(...)`.
fn parse_alch_sort_prefix(inner: &str) -> Option<(bool, &str)> {
    if let Some(after_sort) = skip_bounded_alch_label_sort(inner) {
        return Some((true, after_sort));
    }
    Some((false, inner))
}

/// `.map(param => param.key)` with the optional extra parameter paren;
/// returns the text after the closing paren.
fn parse_alch_map_lambda(inner: &str) -> Option<&str> {
    let rest = inner.strip_prefix('.')?.trim_start();
    let rest = rest.strip_prefix("map")?.trim_start();
    let rest = rest.strip_prefix('(')?.trim_start();
    let (param, after) = parse_alch_map_params(rest)?;
    let rest = after.strip_prefix("=>")?.trim_start();
    let (recv, after) = take_ident(rest)?;
    if recv != param {
        return None;
    }
    let rest = after.trim_start();
    let rest = rest.strip_prefix('.')?.trim_start();
    let rest = rest.strip_prefix("key")?.trim_start();
    let rest = rest.strip_prefix(')')?.trim_start();
    Some(rest)
}

/// The `(param) =>` or `param =>` head of the map lambda.
fn parse_alch_map_params(rest: &str) -> Option<(&str, &str)> {
    if let Some(after_paren) = rest.strip_prefix('(') {
        let after_paren = after_paren.trim_start();
        let (param, after) = take_ident(after_paren)?;
        let after = after.trim_start().strip_prefix(')')?.trim_start();
        Some((param, after))
    } else {
        let (param, after) = take_ident(rest)?;
        Some((param, after.trim_start()))
    }
}

/// Frozen high-alchemy chip order: `.sort((a,b)=>a.label.localeCompare(b.label))`.
fn skip_bounded_alch_label_sort(after: &str) -> Option<&str> {
    let rest = after.strip_prefix('.')?.trim_start();
    let rest = rest.strip_prefix("sort")?.trim_start();
    let rest = rest.strip_prefix('(')?.trim_start();
    let rest = rest.strip_prefix('(')?.trim_start();
    let (a, b, rest) = parse_sort_params(rest)?;
    let rest = parse_sort_lhs_field(rest, a)?;
    let (cmp_recv, rest) = parse_sort_rhs_tail(rest)?;
    if cmp_recv != b {
        return None;
    }
    Some(rest)
}

/// The `(a, b) =>` comparator parameters of the sort call.
fn parse_sort_params(rest: &str) -> Option<(&str, &str, &str)> {
    let (a, rest) = take_ident(rest)?;
    let rest = rest.trim_start().strip_prefix(',')?.trim_start();
    let (b, rest) = take_ident(rest)?;
    let rest = rest.trim_start().strip_prefix(')')?.trim_start();
    let rest = rest.strip_prefix("=>")?.trim_start();
    Some((a, b, rest))
}

/// The `a.label` accessor the comparator reads on the left side.
fn parse_sort_lhs_field<'a>(rest: &'a str, a: &'a str) -> Option<&'a str> {
    let (lhs, rest) = take_ident(rest)?;
    if lhs != a {
        return None;
    }
    let rest = rest.strip_prefix('.')?.trim_start();
    let (field, rest) = take_ident(rest)?;
    if field != "label" {
        return None;
    }
    Some(rest)
}

/// The `b.label` receiver of `.localeCompare(...)` plus the two closing
/// parens; returns the receiver and the remainder.
fn parse_sort_rhs_tail(rest: &str) -> Option<(&str, &str)> {
    let rest = rest.strip_prefix('.')?.trim_start();
    let rest = rest.strip_prefix("localeCompare")?.trim_start();
    let rest = rest.strip_prefix('(')?.trim_start();
    let (cmp_recv, rest) = take_ident(rest)?;
    let rest = rest.strip_prefix('.')?.trim_start();
    let (cmp_field, rest) = take_ident(rest)?;
    if cmp_field != "label" {
        return None;
    }
    let rest = rest.strip_prefix(')')?.trim_start();
    let rest = rest.strip_prefix(')')?.trim_start();
    Some((cmp_recv, rest))
}

/// `presetBuyableNames()` with no args and no trailing expression suffix.
pub(super) fn take_empty_call_expression(after: &str) -> Option<&str> {
    let rest = after.trim_start().strip_prefix('(')?.trim_start();
    let rest = rest.strip_prefix(')')?;
    if value_expression_complete(rest) {
        Some(rest)
    } else {
        None
    }
}

/// Remainder after a finished value: empty, terminator, or the next declaration.
fn value_expression_complete(after: &str) -> bool {
    let rest = after.trim_start();
    if rest.is_empty() || rest.starts_with(';') || rest.starts_with(',') || rest.starts_with('}') {
        return true;
    }
    rest.starts_with("export")
        || rest.starts_with("const ")
        || rest.starts_with("function ")
        || rest.starts_with("let ")
        || rest.starts_with("var ")
        || rest.starts_with("import")
}

/// `FODDER.flatMap(... ITEM_DB.find ... Math.floor(rec.cost * ALCH_RATE|0.6) ...).sort(...)`.
fn high_alchemy_fodder_ident<'a>(file_src: &str, rhs: &'a str) -> Option<&'a str> {
    let rhs = rhs.trim_start();
    let (fodder, rest) = take_ident(rhs)?;
    if fodder == "ITEM_DB" || fodder == "Object" {
        return None;
    }
    if !rest.trim_start().starts_with('.') {
        return None;
    }
    let compact: String = rhs.chars().filter(|c| !c.is_whitespace()).collect();
    if !flat_map_shape_markers_present(&compact) {
        return None;
    }
    if !flat_map_mentions_obj(&compact) {
        return None;
    }
    if !high_alchemy_rate_operand(file_src, &compact)
        && !high_alchemy_alch_value_of(&compact, file_src)
    {
        return None;
    }
    Some(fodder)
}

/// The `.flatMap(` / `ITEM_DB.find` / `.obj===` / cost-rounding / `.sort(`
/// markers every recognized fodder chain carries.
fn flat_map_shape_markers_present(compact: &str) -> bool {
    if !compact.contains(".flatMap(") {
        return false;
    }
    if !compact.contains("ITEM_DB.find") {
        return false;
    }
    if !compact.contains(".obj===") && !compact.contains(".obj==") {
        return false;
    }
    if !compact.contains("Math.floor(") && !compact.contains("alchValueOf(") {
        return false;
    }
    if !compact.contains(".sort(") {
        return false;
    }
    true
}

/// Frozen `AlcherLogic.ts` uses `alchValueOf(rec.cost)` (default `HIGH_ALCH_RATE`).
fn high_alchemy_alch_value_of(compact: &str, file_src: &str) -> bool {
    if !compact.contains("alchValueOf(rec.cost") {
        return false;
    }
    if compact.contains("alchValueOf(rec.cost,HIGH_ALCH_RATE)") {
        let Some(rhs) = const_eq_rhs(file_src, "HIGH_ALCH_RATE") else {
            return false;
        };
        return number_is_point_six(rhs.trim_start());
    }
    if compact.contains("alchValueOf(rec.cost)") {
        let Some(rhs) = const_eq_rhs(file_src, "HIGH_ALCH_RATE") else {
            return const_eq_rhs(file_src, "ALCH_RATE")
                .map(|r| number_is_point_six(r.trim_start()))
                .unwrap_or(false);
        };
        return number_is_point_six(rhs.trim_start());
    }
    false
}

fn flat_map_mentions_obj(compact: &str) -> bool {
    let Some(start) = compact.find(".flatMap(") else {
        return false;
    };
    let after = &compact[start + ".flatMap(".len()..];
    after.contains("obj")
}

fn high_alchemy_rate_operand(file_src: &str, compact: &str) -> bool {
    if compact.contains(".cost*0.6") {
        return rate_token_is_point_six(compact);
    }
    if compact.contains(".cost*ALCH_RATE") {
        let Some(rhs) = const_eq_rhs(file_src, "ALCH_RATE") else {
            return false;
        };
        return number_is_point_six(rhs.trim_start());
    }
    false
}

fn rate_token_is_point_six(compact: &str) -> bool {
    let Some(idx) = compact.find(".cost*0.6") else {
        return false;
    };
    number_is_point_six(&compact[idx + ".cost*".len()..])
}

fn number_is_point_six(s: &str) -> bool {
    let s = s.trim_start();
    let Some(rest) = s.strip_prefix("0.6") else {
        return false;
    };
    !rest.starts_with(|c: char| c.is_ascii_digit())
}

fn parse_fodder_candidates(rhs: &str) -> Option<Vec<ItemOptionCandidate>> {
    let s = rhs.trim_start();
    if !s.starts_with('[') {
        return None;
    }
    let end = find_matching_bracket(s, '[', ']')?;
    let mut rest = s[1..end].trim_start();
    let mut out = Vec::new();
    while !rest.is_empty() {
        if rest.starts_with(',') {
            rest = rest[1..].trim_start();
            continue;
        }
        if !rest.starts_with('{') {
            return None;
        }
        let obj_end = find_matching_bracket(rest, '{', '}')?;
        out.push(parse_fodder_object(&rest[..=obj_end])?);
        rest = rest[obj_end + 1..].trim_start();
        if rest.starts_with(',') {
            rest = rest[1..].trim_start();
        } else if rest.is_empty() {
            break;
        } else {
            return None;
        }
    }
    Some(out)
}

fn parse_fodder_object(obj: &str) -> Option<ItemOptionCandidate> {
    let inner = obj.trim();
    let inner = inner.strip_prefix('{')?;
    let inner = inner.strip_suffix('}')?;
    let mut rest = inner.trim();
    let mut key = None;
    let mut label = None;
    while !rest.is_empty() {
        let (ident, after) = take_ident(rest)?;
        let after = after.trim_start().strip_prefix(':')?.trim_start();
        let (value, n) = scan_quoted(after)?;
        match ident {
            "obj" if key.is_none() => key = Some(value),
            "label" if label.is_none() => label = Some(value),
            _ => return None,
        }
        rest = after[n..].trim_start();
        if rest.starts_with(',') {
            rest = rest[1..].trim_start();
        } else if rest.is_empty() {
            break;
        } else {
            return None;
        }
    }
    Some(ItemOptionCandidate {
        key: key.filter(|k| !k.is_empty())?,
        label,
    })
}
