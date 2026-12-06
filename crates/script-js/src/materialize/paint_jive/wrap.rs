//! `wrapText` for the paint text: words fill each line up to its column count,
//! continuation lines take the caller's indent, and a word longer than a line
//! breaks across lines.

/// Frozen `wrapText` from `paint/paintLogic.ts:155-188`.
pub(super) fn wrap_text(text: &str, cols: f64, indent: f64) -> Vec<String> {
    let Some((cols, pad_len)) = wrap_geometry(text, cols, indent) else {
        return Vec::new();
    };
    let mut wrap = Wrap {
        lines: Vec::new(),
        line: String::new(),
        line_len: 0,
        pad: " ".repeat(pad_len),
        cols,
        pad_len,
    };
    for word in text.split_whitespace() {
        wrap.add_word(word);
    }
    wrap.flush();
    wrap.lines
}

/// The column count and the continuation indent, or None when no line fits.
fn wrap_geometry(text: &str, cols: f64, indent: f64) -> Option<(usize, usize)> {
    if cols <= 0.0 || cols.is_nan() {
        return None;
    }
    let max_cols = text.chars().count().saturating_add(1);
    let cols = if cols.is_finite() {
        (cols.floor() as usize).min(max_cols)
    } else {
        max_cols
    };
    if cols == 0 {
        return None;
    }
    let pad_len = if indent.is_nan() {
        0
    } else {
        indent.min(cols.saturating_sub(1) as f64).max(0.0).trunc() as usize
    };
    Some((cols, pad_len))
}

/// The wrap state: finished lines, the line being filled, and the geometry.
struct Wrap {
    lines: Vec<String>,
    line: String,
    line_len: usize,
    pad: String,
    cols: usize,
    pad_len: usize,
}

impl Wrap {
    fn room(&self) -> usize {
        wrap_room(self.lines.is_empty(), self.cols, self.pad_len)
    }

    fn flush(&mut self) {
        flush_wrap_line(
            &mut self.lines,
            &mut self.line,
            &mut self.line_len,
            &self.pad,
        );
    }

    fn add_word(&mut self, mut word: &str) {
        let mut word_len = word.chars().count();
        while word_len > self.room() {
            self.flush();
            let take = self.room();
            let split_at = word
                .char_indices()
                .nth(take)
                .map_or(word.len(), |(index, _)| index);
            let (part, rest) = word.split_at(split_at);
            let mut wrapped = String::with_capacity(self.pad.len() + part.len());
            if !self.lines.is_empty() {
                wrapped.push_str(&self.pad);
            }
            wrapped.push_str(part);
            self.lines.push(wrapped);
            word = rest;
            word_len = word.chars().count();
        }

        let room = self.room();
        if self.line_len == 0 {
            self.line.push_str(word);
            self.line_len = word_len;
        } else if self.line_len + 1 + word_len <= room {
            self.line.push(' ');
            self.line.push_str(word);
            self.line_len += 1 + word_len;
        } else {
            self.flush();
            self.line.push_str(word);
            self.line_len = word_len;
        }
    }
}

fn wrap_room(first_line: bool, cols: usize, pad_len: usize) -> usize {
    if first_line {
        cols
    } else {
        cols - pad_len
    }
}

fn flush_wrap_line(lines: &mut Vec<String>, line: &mut String, line_len: &mut usize, pad: &str) {
    if line.is_empty() {
        return;
    }
    if lines.is_empty() {
        lines.push(std::mem::take(line));
    } else {
        let mut wrapped = String::with_capacity(pad.len() + line.len());
        wrapped.push_str(pad);
        wrapped.push_str(line);
        lines.push(wrapped);
        line.clear();
    }
    *line_len = 0;
}
