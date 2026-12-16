use super::*;

/// World-map `/` is a line break in `maps/labels.txt`. Display sites show a
/// space; the stored name and search index stay unchanged. Formatting writes
/// the mapped slices directly, so list captions do not allocate a temporary
/// name `String` before `format!`.
#[derive(Clone, Copy, Debug)]
pub struct DisplayName<'a>(&'a str);

impl<'a> DisplayName<'a> {
    #[inline]
    pub const fn new(raw: &'a str) -> Self {
        Self(raw)
    }
}

impl fmt::Display for DisplayName<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut rest = self.0;
        while let Some(i) = rest.find('/') {
            f.write_str(&rest[..i])?;
            f.write_str(" ")?;
            rest = &rest[i + 1..];
        }
        f.write_str(rest)
    }
}

/// Append the display form of `raw` onto `out` (`/` → space). The canvas
/// path writes into a reused buffer so slash names do not allocate a
/// temporary `String` per visible POI.
pub fn display_name_into(raw: &str, out: &mut String) {
    out.reserve(raw.len());
    let mut rest = raw;
    while let Some(i) = rest.find('/') {
        out.push_str(&rest[..i]);
        out.push(' ');
        rest = &rest[i + 1..];
    }
    out.push_str(rest);
}
