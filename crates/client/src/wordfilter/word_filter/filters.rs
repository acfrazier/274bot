use super::Tables;
use super::WordFilter;

impl WordFilter {
    pub(super) fn filter_tlds(tables: &Tables, chars: &mut [char]) {
        let mut period: Vec<char> = chars.to_vec();
        let mut slash: Vec<char> = chars.to_vec();
        Self::filter_bad_combinations(tables, None, &mut period, &Self::PERIOD);
        Self::filter_bad_combinations(tables, None, &mut slash, &Self::SLASH);
        for index in 0..tables.tlds.len() {
            Self::filter_tld(
                &slash,
                tables.tld_types[index],
                chars,
                &tables.tlds[index],
                &period,
            );
        }
    }

    pub(super) fn filter_bad_words(tables: &Tables, chars: &mut [char]) {
        for _combo_index in 0..2 {
            for index in (0..tables.bad_words.len()).rev() {
                Self::filter_bad_combinations(
                    tables,
                    tables.bad_combinations[index].as_deref(),
                    chars,
                    &tables.bad_words[index],
                );
            }
        }
    }

    pub(super) fn filter_domains(tables: &Tables, chars: &mut [char]) {
        let mut ampersat: Vec<char> = chars.to_vec();
        let mut period: Vec<char> = chars.to_vec();
        Self::filter_bad_combinations(tables, None, &mut ampersat, &Self::AMPERSAT);
        Self::filter_bad_combinations(tables, None, &mut period, &Self::PERIOD);
        for index in (0..tables.domains.len()).rev() {
            Self::filter_domain(&period, &ampersat, &tables.domains[index], chars);
        }
    }

    // TS quirk: `startIndex` is recomputed every iteration (the Java `var3`
    // run counter was lost in the reimplementation), so this never masks and
    // only advances `currentIndex` past the number runs. Ported as-is, apart
    // from TS's dead `startIndex = 0` reset after the mask.
    pub(super) fn filter_fragments(chars: &mut [char]) {
        let mut current_index: i32 = 0;
        while (current_index as usize) < chars.len() {
            let number_index: i32 = Self::index_of_number(chars, current_index);
            if number_index == -1 {
                return;
            }
            let mut is_symbol_or_not_lowercase_alpha: bool = false;
            for index in current_index..number_index {
                if !Self::is_symbol(chars[index as usize])
                    && !Self::is_not_lowercase_alpha(chars[index as usize])
                {
                    is_symbol_or_not_lowercase_alpha = true;
                    break;
                }
            }
            let mut start_index: i32 = 0;
            if is_symbol_or_not_lowercase_alpha {
                start_index = 0;
            }
            if start_index == 0 {
                start_index = 1;
                current_index = number_index;
            }
            let mut value: i32 = 0;
            for &char in &chars[number_index as usize..current_index as usize] {
                value = value * 10 + char as i32 - 48;
            }
            if value <= 255 && current_index - number_index <= 8 {
                start_index += 1;
            } else {
                start_index = 0;
            }
            if start_index == 4 {
                Self::mask_chars(number_index, current_index, chars);
            }
            current_index = Self::index_of_non_number(current_index, chars);
        }
    }

    pub(super) fn is_bad_fragment(tables: &Tables, chars: &[char]) -> bool {
        if Self::is_numerical_chars(chars) {
            return true;
        }
        let value: i32 = Self::get_integer(chars);
        let fragments: &[i32] = &tables.fragments;
        let fragments_length: usize = fragments.len();
        if fragments_length == 0 {
            return false;
        }
        if value == fragments[0] || value == fragments[fragments_length - 1] {
            return true;
        }
        let mut start: i32 = 0;
        let mut end: i32 = (fragments_length - 1) as i32;
        while start <= end {
            let mid: i32 = (start + end) / 2;
            if value == fragments[mid as usize] {
                return true;
            } else if value < fragments[mid as usize] {
                end = mid - 1;
            } else {
                start = mid + 1;
            }
        }
        false
    }
}
