//! Lexer for RuneScript script text: comment stripping, tokens and strings.
use super::{calls_in, Tok, UNPARSED};

/// The comment starting at `text[i]`: `None` when none starts there,
/// `Some(None)` for a `/* */` comment that never closes, otherwise the index
/// just past it (a `//` comment stops before its newline).
fn comment_at(text: &str, i: usize) -> Option<Option<usize>> {
    let rest = text.get(i..)?;
    if rest.starts_with("//") {
        Some(Some(rest.find('\n').map_or(text.len(), |n| i + n)))
    } else {
        let body = rest.strip_prefix("/*")?;
        Some(body.find("*/").map(|n| i + 2 + n + 2))
    }
}

/// `text` with every `/* … */` comment removed. Strings and `//` comments
/// are skipped as in [`lex`], so a `/*` inside either is not a comment;
/// `//` comments stay for the callers' own line readers. A removed comment
/// leaves one space and its newlines, so the line structure holds. An
/// unterminated comment removes the rest of the text.
pub(in crate::transport) fn strip_block_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let b = text.as_bytes();
    let (mut i, mut copied) = (0, 0);
    while i < b.len() {
        if let Some(end) = comment_at(text, i) {
            let end = end.unwrap_or(b.len());
            if b[i + 1] == b'*' {
                out.push_str(&text[copied..i]);
                out.push(' ');
                out.extend(text[i..end].matches('\n'));
                copied = end;
            }
            i = end;
        } else if b[i] == b'"' {
            // A string that never closes is left to its line's end.
            i = match scan_string(text, i) {
                Some((end, _)) => end,
                None => line_end(text, i),
            };
        } else {
            i += 1;
        }
    }
    out.push_str(&text[copied..]);
    out
}

/// The index of the newline ending the line that holds `text[i]`, or the
/// text's end when the line is the last.
fn line_end(text: &str, i: usize) -> usize {
    text[i..].find('\n').map_or(text.len(), |n| i + n)
}

/// Tokens of a script body: `//` and `/* */` comments dropped, strings
/// (with `<…>` interpolations that may nest strings) one [`Tok::Str`]
/// carrying the calls of its interpolations. `None` for an unterminated
/// string, comment or interpolation.
pub(in crate::transport) fn lex(text: &str) -> Option<Vec<Tok>> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let (next, tok) = next_token(text, b, i)?;
        out.extend(tok);
        i = next;
    }
    Some(out)
}

/// The token starting at `b[i]` (`None` for whitespace or a comment) and the
/// index just past it.
fn next_token(text: &str, b: &[u8], i: usize) -> Option<(usize, Option<Tok>)> {
    let c = b[i];
    if c.is_ascii_whitespace() {
        return Some((i + 1, None));
    }
    if let Some(end) = comment_at(text, i) {
        return Some((end?, None));
    }
    if c == b'"' {
        let (end, calls) = scan_string(text, i)?;
        return Some((end, Some(Tok::Str(calls))));
    }
    if is_word_start(c) {
        let end = word_end(b, i);
        return Some((end, Some(word_tok(&text[i..end]))));
    }
    let (p, n) = punct_at(b, i);
    Some((i + n, Some(Tok::Punct(p))))
}

/// Whether a byte starts a word token (an identifier with its sigil).
fn is_word_start(c: u8) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, b'_' | b'~' | b'$' | b'%' | b'^' | b'@' | b'.')
}

/// Index just past the word that starts at `b[start]`.
fn word_end(b: &[u8], start: usize) -> usize {
    let mut i = start + 1;
    while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
        i += 1;
    }
    i
}

/// A number token when the word parses as one, else a word token.
fn word_tok(word: &str) -> Tok {
    match word.parse::<i32>() {
        Ok(n) => Tok::Num(n),
        Err(_) => Tok::Word(word.to_string()),
    }
}

/// Single-byte punctuation tokens, each spelled as its one-byte string.
const SINGLE_PUNCT: &[&str] = &[
    "(", ")", "{", "}", ",", ";", "=", "!", "<", ">", "&", "|", "+", "-", "*", "/", ":",
];

/// The punctuation token at `b[i]` and its byte length: a two-byte operator
/// when one starts there, else a single byte (an unknown byte is `?`).
fn punct_at(b: &[u8], i: usize) -> (&'static str, usize) {
    let two: &[u8] = b.get(i..i + 2).unwrap_or(&b[i..i + 1]);
    match two {
        b">=" => (">=", 2),
        b"<=" => ("<=", 2),
        _ => {
            let c = b[i];
            let p = SINGLE_PUNCT
                .iter()
                .copied()
                .find(|p| p.as_bytes()[0] == c)
                .unwrap_or("?");
            (p, 1)
        }
    }
}

/// Index just past the string opening at `text[start]`, and the calls its
/// `<…>` segments make. RuneScript text writes a literal `<` as `<lt>`, so
/// every `<` opens a tag or interpolation (`<p,neutral>`, `<$name>`,
/// `<~proc>`, `<text_gender("Sir", "Madam")>` with nested strings) that
/// runs to its `>`; its inside is lexed as script and its calls kept. A
/// segment or string that never closes leaves the text unlexed (`None`).
fn scan_string(text: &str, start: usize) -> Option<(usize, Vec<String>)> {
    let b = text.as_bytes();
    let mut calls = Vec::new();
    let mut i = start + 1;
    while i < b.len() {
        match b[i] {
            b'\\' => i += 2,
            b'"' => return Some((i + 1, calls)),
            b'<' => {
                let mut j = i + 1;
                while *b.get(j)? != b'>' {
                    j = if b[j] == b'"' {
                        scan_string(text, j)?.0
                    } else {
                        j + 1
                    };
                }
                match lex(&text[i + 1..j]) {
                    Some(toks) => calls.extend(calls_in(&toks)),
                    None => calls.push(UNPARSED.to_string()),
                }
                i = j + 1;
            }
            _ => i += 1,
        }
    }
    None
}
