use super::Tables;
use super::WordFilter;

struct BadCharState {
    index: i32,
    bad_index: i32,
    count: i32,
    has_symbol: bool,
    has_number: bool,
    has_digit: bool,
}

impl WordFilter {
    fn process_single_bad_position(
        tables: &Tables,
        combos: Option<&[[i32; 2]]>,
        chars: &mut [char],
        bads: &[i32],
        start_index: i32,
    ) {
        let (current_index, bad_index, has_symbol, has_number, has_digit) =
            Self::process_bad_characters(chars, bads, start_index);
        // TS first reads `chars[currentIndex]`/`chars[currentIndex + 1]`
        // here but the values are reassigned before either branch uses
        // them, so the reads are dropped.
        if bad_index < bads.len() as i32 || has_number && has_digit {
            return;
        }
        let should_filter: bool = if has_symbol {
            Self::check_symbol_filter(tables, chars, start_index, current_index)
        } else {
            Self::check_combo_filter(combos, chars, start_index, current_index)
        };
        if !should_filter {
            return;
        }
        let mut numeral_count: i32 = 0;
        let mut alpha_count: i32 = 0;
        for &char in &chars[start_index as usize..current_index as usize] {
            if Self::is_numerical(char) {
                numeral_count += 1;
            } else if Self::is_alpha(char) {
                alpha_count += 1;
            }
        }
        if numeral_count <= alpha_count {
            Self::mask_chars(start_index, current_index, chars);
        }
    }

    pub(super) fn filter_bad_combinations(
        tables: &Tables,
        combos: Option<&[[i32; 2]]>,
        chars: &mut [char],
        bads: &[i32],
    ) {
        if bads.len() > chars.len() {
            return;
        }
        let mut start_index: i32 = 0;
        while start_index as usize <= chars.len() - bads.len() {
            Self::process_single_bad_position(tables, combos, chars, bads, start_index);
            start_index += 1;
        }
    }

    fn check_symbol_filter(
        tables: &Tables,
        chars: &[char],
        start_index: i32,
        current_index: i32,
    ) -> bool {
        let mut is_before_symbol: bool = false;
        let mut is_after_symbol: bool = false;
        if start_index - 1 < 0
            || (Self::is_symbol(chars[(start_index - 1) as usize])
                && chars[(start_index - 1) as usize] != '\'')
        {
            is_before_symbol = true;
        }
        if current_index >= chars.len() as i32
            || (Self::is_symbol(chars[current_index as usize])
                && chars[current_index as usize] != '\'')
        {
            is_after_symbol = true;
        }
        if !is_before_symbol || !is_after_symbol {
            let mut is_substring_valid: bool = false;
            let mut local_index: i32;
            if is_before_symbol {
                local_index = start_index;
            } else {
                local_index = start_index - 2;
            }
            while !is_substring_valid && local_index < current_index {
                if local_index >= 0
                    && (!Self::is_symbol(chars[local_index as usize])
                        || chars[local_index as usize] == '\'')
                {
                    let mut local_sub_string: Vec<char> = Vec::new();
                    let mut local_sub_string_index: i32 = 0;
                    while local_sub_string_index < 3
                        && (local_index + local_sub_string_index) < chars.len() as i32
                        && (!Self::is_symbol(
                            chars[(local_index + local_sub_string_index) as usize],
                        ) || chars[(local_index + local_sub_string_index) as usize] == '\'')
                    {
                        local_sub_string
                            .push(chars[(local_index + local_sub_string_index) as usize]);
                        local_sub_string_index += 1;
                    }
                    let mut is_sub_string_valid_condition: bool = true;
                    if local_sub_string_index == 0 {
                        is_sub_string_valid_condition = false;
                    }
                    if local_sub_string_index < 3
                        && local_index > 0
                        && (!Self::is_symbol(chars[(local_index - 1) as usize])
                            || chars[(local_index - 1) as usize] == '\'')
                    {
                        is_sub_string_valid_condition = false;
                    }
                    if is_sub_string_valid_condition
                        && !Self::is_bad_fragment(tables, &local_sub_string)
                    {
                        is_substring_valid = true;
                    }
                }
                local_index += 1;
            }
            if !is_substring_valid {
                return false;
            }
        }
        true
    }

    fn check_combo_filter(
        combos: Option<&[[i32; 2]]>,
        chars: &[char],
        start_index: i32,
        current_index: i32,
    ) -> bool {
        let mut current_char: char = ' ';
        if start_index > 0 {
            current_char = chars[(start_index - 1) as usize];
        }
        let mut next_char: char = ' ';
        if current_index < chars.len() as i32 {
            next_char = chars[current_index as usize];
        }
        let current: i32 = Self::get_index(current_char);
        let next: i32 = Self::get_index(next_char);
        if let Some(combos) = combos {
            if Self::combo_matches(current, combos, next) {
                return false;
            }
        }
        true
    }

    fn process_bad_char_step(
        chars: &[char],
        bads: &[i32],
        start_index: i32,
        state: &mut BadCharState,
    ) -> bool {
        let current_char: char = chars[state.index as usize];
        let next_char: char = if state.index + 1 < chars.len() as i32 {
            chars[(state.index + 1) as usize]
        } else {
            '\u{0}'
        };
        let current_length: i32 = if state.bad_index < bads.len() as i32 {
            Self::get_emulated_bad_char_len(
                next_char,
                Self::from_code(bads[state.bad_index as usize]),
                current_char,
            )
        } else {
            0
        };
        if current_length > 0 {
            if current_length == 1 && Self::is_numerical(current_char) {
                state.has_number = true;
            }
            if current_length == 2
                && (Self::is_numerical(current_char) || Self::is_numerical(next_char))
            {
                state.has_number = true;
            }
            state.index += current_length;
            state.bad_index += 1;
            return true;
        }
        if state.bad_index == 0 {
            return false;
        }
        let previous_length: i32 = Self::get_emulated_bad_char_len(
            next_char,
            Self::from_code(bads[(state.bad_index - 1) as usize]),
            current_char,
        );
        if previous_length > 0 {
            state.index += previous_length;
            return true;
        }
        if state.bad_index >= bads.len() as i32 || !Self::is_not_lowercase_alpha(current_char) {
            return false;
        }
        if Self::is_symbol(current_char) && current_char != '\'' {
            state.has_symbol = true;
        }
        if Self::is_numerical(current_char) {
            state.has_digit = true;
        }
        state.index += 1;
        state.count += 1;
        ((state.count * 100) / (state.index - start_index)) <= 90
    }

    pub(super) fn process_bad_characters(
        chars: &[char],
        bads: &[i32],
        start_index: i32,
    ) -> (i32, i32, bool, bool, bool) {
        let mut state = BadCharState {
            index: start_index,
            bad_index: 0,
            count: 0,
            has_symbol: false,
            has_number: false,
            has_digit: false,
        };
        while state.index < chars.len() as i32 && !(state.has_number && state.has_digit) {
            if !Self::process_bad_char_step(chars, bads, start_index, &mut state) {
                break;
            }
        }
        (
            state.index,
            state.bad_index,
            state.has_symbol,
            state.has_number,
            state.has_digit,
        )
    }

    pub(super) fn combo_matches(current_index: i32, combos: &[[i32; 2]], next_index: i32) -> bool {
        let mut start: i32 = 0;
        let mut end: i32 = (combos.len() - 1) as i32;
        while start <= end {
            let mid: i32 = (start + end) / 2;
            if combos[mid as usize][0] == current_index && combos[mid as usize][1] == next_index {
                return true;
            } else if current_index < combos[mid as usize][0]
                || (current_index == combos[mid as usize][0]
                    && next_index < combos[mid as usize][1])
            {
                end = mid - 1;
            } else {
                start = mid + 1;
            }
        }
        false
    }
}
