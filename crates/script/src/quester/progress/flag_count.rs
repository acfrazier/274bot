use super::{rule_matches, CompiledProgressFlagRule, CountCapture, NormalizedJournal};

pub(super) fn capture_number(
    rule: &CompiledProgressFlagRule,
    journal: &NormalizedJournal,
    capture: CountCapture,
) -> Option<u32> {
    let width = smallest_match_width(rule, journal)?;
    let mut seen_lines = vec![false; journal.lines.len()];
    let mut count = None;
    // A flag's capture belongs to the smallest matching span of journal
    // lines, so a number on another line cannot become its count. If more
    // than one matching span contributes a number, ambiguity stays unknown.
    for start in 0..journal.lines.len() {
        for end in start..journal.lines.len() {
            if end - start != width {
                continue;
            }
            if !span_matches(rule, journal, start, end) {
                continue;
            }
            for (line_index, range) in journal.lines[start..=end].iter().enumerate() {
                let line_index = start + line_index;
                if seen_lines[line_index] {
                    continue;
                }
                seen_lines[line_index] = true;
                read_line_count(&journal.text[range.clone()], capture, &mut count)?;
            }
        }
    }
    count
}

/// The fewest journal lines in any span that matches the flag's needles.
fn smallest_match_width(
    rule: &CompiledProgressFlagRule,
    journal: &NormalizedJournal,
) -> Option<usize> {
    let mut best_width = None;
    for start in 0..journal.lines.len() {
        for end in start..journal.lines.len() {
            if !span_matches(rule, journal, start, end) {
                continue;
            }
            let width = end - start;
            if best_width.is_none_or(|best| width < best) {
                best_width = Some(width);
            }
        }
    }
    best_width
}

fn span_matches(
    rule: &CompiledProgressFlagRule,
    journal: &NormalizedJournal,
    start: usize,
    end: usize,
) -> bool {
    let window = &journal.text[journal.lines[start].start..journal.lines[end].end];
    rule_matches(&rule.all, &rule.any, &[], window)
}

/// Adds the digit runs on one line to `count`. `None` when a second capture
/// appears or a number exceeds the capture's digit limit.
fn read_line_count(line: &str, capture: CountCapture, count: &mut Option<u32>) -> Option<()> {
    let bytes = line.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if !bytes[index].is_ascii_digit() {
            index += 1;
            continue;
        }
        let begin = index;
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            index += 1;
        }
        let digits = &line[begin..index];
        if digits.len() > capture.max_digits as usize || count.is_some() {
            return None;
        }
        *count = Some(digits.parse::<u32>().ok()?);
    }
    Some(())
}
