//! Shared source-view helpers for static parsing.

/// Removes one leading UTF-8 BOM from parser input and returns its byte length.
pub(crate) fn strip_bom(source: &str) -> (&str, usize) {
    source
        .strip_prefix('\u{feff}')
        .map_or((source, 0), |text| (text, '\u{feff}'.len_utf8()))
}
