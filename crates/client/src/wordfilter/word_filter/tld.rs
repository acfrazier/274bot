use super::WordFilter;

struct FilterBounds<'a> {
    index: i32,
    current_index: i32,
    chars: &'a [char],
    period: &'a [char],
    slash: &'a [char],
    period_filter_status: i32,
    slash_filter_status: i32,
}

impl<'a> FilterBounds<'a> {
    fn compute(&self) -> (i32, i32) {
        let mut start_filter_index: i32 = self.index;
        let mut end_filter_index: i32 = self.current_index - 1;

        if self.period_filter_status > 2 {
            if self.period_filter_status == 4 {
                start_filter_index = WordFilter::find_star_backwards(
                    self.period,
                    start_filter_index,
                    self.index - 1,
                );
            }
            start_filter_index = WordFilter::extend_start_backwards(self.chars, start_filter_index);
        }

        if self.slash_filter_status > 2 {
            if self.slash_filter_status == 4 {
                end_filter_index = WordFilter::find_star_forwards(
                    self.slash,
                    end_filter_index,
                    end_filter_index + 1,
                );
            }
            end_filter_index = WordFilter::extend_end_forwards(self.chars, end_filter_index);
        }

        (start_filter_index, end_filter_index)
    }
}

impl WordFilter {
    // TS declares `foundPeriod = false` up front and resets it before every
    // extension scan. Only the resets are ever read, so the declaration here
    // leaves it unassigned.
    pub(super) fn filter_tld(
        slash: &[char],
        tld_type: i32,
        chars: &mut [char],
        tld: &[i32],
        period: &[char],
    ) {
        if tld.len() > chars.len() {
            return;
        }
        let mut index: i32 = 0;
        while index as usize <= chars.len() - tld.len() {
            let (current_index, tld_index) = Self::process_tlds(chars, tld, index);
            if tld_index < tld.len() as i32 {
                index += 1;
                continue;
            }
            let period_filter_status: i32 =
                Self::prefix_symbol_status(index, chars, 3, period, &[',', '.']);
            let slash_filter_status: i32 =
                Self::suffix_symbol_status(current_index - 1, chars, 5, slash, &['\\', '/']);
            let should_filter =
                Self::tld_should_filter(tld_type, period_filter_status, slash_filter_status);
            if should_filter {
                let (start_filter_index, end_filter_index) = FilterBounds {
                    index,
                    current_index,
                    chars,
                    period,
                    slash,
                    period_filter_status,
                    slash_filter_status,
                }
                .compute();
                Self::mask_chars(start_filter_index, end_filter_index + 1, chars);
            }
            index += 1;
        }
    }

    fn tld_should_filter(tld_type: i32, period_status: i32, slash_status: i32) -> bool {
        if tld_type == 1 && period_status > 0 && slash_status > 0 {
            return true;
        }
        if tld_type == 2
            && ((period_status > 2 && slash_status > 0) || (period_status > 0 && slash_status > 2))
        {
            return true;
        }
        if tld_type == 3 && period_status > 0 && slash_status > 2 {
            return true;
        }
        false
    }

    pub(super) fn extend_start_backwards(chars: &[char], mut start: i32) -> i32 {
        let mut found_symbol = false;
        let mut period_index: i32 = start - 1;
        while period_index >= 0 {
            if found_symbol {
                if Self::is_symbol(chars[period_index as usize]) {
                    break;
                }
                start = period_index;
            } else if !Self::is_symbol(chars[period_index as usize]) {
                found_symbol = true;
                start = period_index;
            }
            period_index -= 1;
        }
        start
    }

    pub(super) fn extend_end_forwards(chars: &[char], mut end: i32) -> i32 {
        let mut found_symbol = false;
        let mut period_index: i32 = end + 1;
        while period_index < chars.len() as i32 {
            if found_symbol {
                if Self::is_symbol(chars[period_index as usize]) {
                    break;
                }
                end = period_index;
            } else if !Self::is_symbol(chars[period_index as usize]) {
                found_symbol = true;
                end = period_index;
            }
            period_index += 1;
        }
        end
    }

    pub(super) fn find_star_backwards(period: &[char], mut start: i32, from: i32) -> i32 {
        let mut found_star = false;
        let mut period_index: i32 = from;
        while period_index >= 0 {
            if found_star {
                if period[period_index as usize] != '*' {
                    break;
                }
                start = period_index;
            } else if period[period_index as usize] == '*' {
                start = period_index;
                found_star = true;
            }
            period_index -= 1;
        }
        start
    }

    pub(super) fn find_star_forwards(slash: &[char], mut end: i32, from: i32) -> i32 {
        let mut found_star = false;
        let mut period_index: i32 = from;
        while period_index < slash.len() as i32 {
            if found_star {
                if slash[period_index as usize] != '*' {
                    break;
                }
                end = period_index;
            } else if slash[period_index as usize] == '*' {
                end = period_index;
                found_star = true;
            }
            period_index += 1;
        }
        end
    }

    pub(super) fn process_tlds(chars: &[char], tld: &[i32], mut current_index: i32) -> (i32, i32) {
        let mut tld_index: i32 = 0;
        while (current_index as usize) < chars.len() && (tld_index as usize) < tld.len() {
            let current_char: char = chars[current_index as usize];
            let next_char: char = if (current_index + 1) < chars.len() as i32 {
                chars[(current_index + 1) as usize]
            } else {
                '\u{0}'
            };
            let current_length: i32 = Self::get_emulated_domain_char_len(
                next_char,
                Self::from_code(tld[tld_index as usize]),
                current_char,
            );
            if current_length > 0 {
                current_index += current_length;
                tld_index += 1;
            } else {
                if tld_index == 0 {
                    break;
                }
                let previous_length: i32 = Self::get_emulated_domain_char_len(
                    next_char,
                    Self::from_code(tld[(tld_index - 1) as usize]),
                    current_char,
                );
                if previous_length > 0 {
                    current_index += previous_length;
                } else {
                    if !Self::is_symbol(current_char) {
                        break;
                    }
                    current_index += 1;
                }
            }
        }
        (current_index, tld_index)
    }
}
