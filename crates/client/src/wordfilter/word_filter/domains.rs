use super::WordFilter;

impl WordFilter {
    // TS tests these pairs as separate `else if` arms in this order;
    // consecutive arms with the same result are joined with `||`.
    pub(super) fn get_emulated_domain_char_len(
        next_char: char,
        domain_char: char,
        current_char: char,
    ) -> i32 {
        if domain_char == current_char || (domain_char == 'o' && current_char == '0') {
            return 1;
        } else if domain_char == 'o' && current_char == '(' && next_char == ')' {
            return 2;
        } else if (domain_char == 'c'
            && (current_char == '(' || current_char == '<' || current_char == '['))
            || (domain_char == 'e' && current_char == '€')
            || (domain_char == 's' && current_char == '$')
            || (domain_char == 'l' && current_char == 'i')
        {
            return 1;
        }
        0
    }

    pub(super) fn filter_domain(
        period: &[char],
        ampersat: &[char],
        domain: &[i32],
        chars: &mut [char],
    ) {
        let domain_length: usize = domain.len();
        let chars_length: usize = chars.len();
        // TS relies on a negative loop bound when the domain is longer; guard
        // the usize subtraction instead.
        if domain_length > chars_length {
            return;
        }
        let mut index: i32 = 0;
        while index as usize <= chars_length - domain_length {
            let (matched, current_index) = Self::find_matching_domain(index, domain, chars);
            if matched {
                let ampersat_status: i32 =
                    Self::prefix_symbol_status(index, chars, 3, ampersat, &['@']);
                let period_status: i32 =
                    Self::suffix_symbol_status(current_index - 1, chars, 3, period, &['.', ',']);
                if ampersat_status > 2 || period_status > 2 {
                    Self::mask_chars(index, current_index, chars);
                }
            }
            index += 1;
        }
    }

    pub(super) fn find_matching_domain(
        start_index: i32,
        domain: &[i32],
        chars: &[char],
    ) -> (bool, i32) {
        let domain_length: usize = domain.len();
        let mut current_index: i32 = start_index;
        let mut domain_index: i32 = 0;
        while (current_index as usize) < chars.len() && (domain_index as usize) < domain_length {
            let current_char: char = chars[current_index as usize];
            let next_char: char = if (current_index + 1) < chars.len() as i32 {
                chars[(current_index + 1) as usize]
            } else {
                '\u{0}'
            };
            let current_length: i32 = Self::get_emulated_domain_char_len(
                next_char,
                Self::from_code(domain[domain_index as usize]),
                current_char,
            );
            if current_length > 0 {
                current_index += current_length;
                domain_index += 1;
            } else {
                if domain_index == 0 {
                    break;
                }
                let previous_length: i32 = Self::get_emulated_domain_char_len(
                    next_char,
                    Self::from_code(domain[(domain_index - 1) as usize]),
                    current_char,
                );
                if previous_length > 0 {
                    // TS also does `startIndex++` here; its local `startIndex`
                    // is never read again, so it is dropped.
                    current_index += previous_length;
                } else {
                    if (domain_index as usize) >= domain_length || !Self::is_symbol(current_char) {
                        break;
                    }
                    current_index += 1;
                }
            }
        }
        ((domain_index as usize) >= domain_length, current_index)
    }
}
