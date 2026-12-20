use super::WordFilter;

impl WordFilter {
    pub(super) fn is_symbol(char: char) -> bool {
        !Self::is_alpha(char) && !Self::is_numerical(char)
    }

    pub(super) fn is_not_lowercase_alpha(char: char) -> bool {
        if Self::is_lowercase_alpha(char) {
            char == 'v' || char == 'x' || char == 'j' || char == 'q' || char == 'z'
        } else {
            true
        }
    }

    pub(super) fn is_alpha(char: char) -> bool {
        Self::is_lowercase_alpha(char) || Self::is_uppercase_alpha(char)
    }

    pub(super) fn is_numerical(char: char) -> bool {
        char.is_ascii_digit()
    }

    pub(super) fn is_lowercase_alpha(char: char) -> bool {
        char.is_ascii_lowercase()
    }

    pub(super) fn is_uppercase_alpha(char: char) -> bool {
        char.is_ascii_uppercase()
    }

    pub(super) fn is_numerical_chars(chars: &[char]) -> bool {
        for char in chars {
            if !Self::is_numerical(*char) && *char != '\u{0}' {
                return false;
            }
        }
        true
    }

    pub(super) fn mask_chars(offset: i32, length: i32, chars: &mut [char]) {
        for index in offset..length {
            chars[index as usize] = '*';
        }
    }

    pub(super) fn masked_count_backwards(chars: &[char], offset: i32) -> i32 {
        let mut count: i32 = 0;
        let mut index: i32 = offset - 1;
        while index >= 0 && Self::is_symbol(chars[index as usize]) {
            if chars[index as usize] == '*' {
                count += 1;
            }
            index -= 1;
        }
        count
    }

    pub(super) fn masked_count_forwards(chars: &[char], offset: i32) -> i32 {
        let mut count: i32 = 0;
        let mut index: i32 = offset + 1;
        while index < chars.len() as i32 && Self::is_symbol(chars[index as usize]) {
            if chars[index as usize] == '*' {
                count += 1;
            }
            index += 1;
        }
        count
    }

    pub(super) fn masked_chars_status(
        chars: &[char],
        filtered: &[char],
        offset: i32,
        length: i32,
        prefix: bool,
    ) -> i32 {
        let count: i32 = if prefix {
            Self::masked_count_backwards(filtered, offset)
        } else {
            Self::masked_count_forwards(filtered, offset)
        };
        if count >= length {
            return 4;
        } else if Self::is_symbol(if prefix {
            Self::get(chars, offset - 1)
        } else {
            Self::get(chars, offset + 1)
        }) {
            return 1;
        }
        0
    }

    pub(super) fn prefix_symbol_status(
        offset: i32,
        chars: &[char],
        length: i32,
        symbol_chars: &[char],
        symbols: &[char],
    ) -> i32 {
        if offset == 0 {
            return 2;
        }
        let mut index: i32 = offset - 1;
        while index >= 0 && Self::is_symbol(chars[index as usize]) {
            if symbols.contains(&chars[index as usize]) {
                return 3;
            }
            index -= 1;
        }
        Self::masked_chars_status(chars, symbol_chars, offset, length, true)
    }

    pub(super) fn suffix_symbol_status(
        offset: i32,
        chars: &[char],
        length: i32,
        symbol_chars: &[char],
        symbols: &[char],
    ) -> i32 {
        if offset + 1 == chars.len() as i32 {
            return 2;
        }
        let mut index: i32 = offset + 1;
        while index < chars.len() as i32 && Self::is_symbol(chars[index as usize]) {
            if symbols.contains(&chars[index as usize]) {
                return 3;
            }
            index += 1;
        }
        Self::masked_chars_status(chars, symbol_chars, offset, length, false)
    }

    pub(super) fn format(chars: &mut [char]) {
        let mut pos: i32 = 0;
        for index in 0..chars.len() {
            if Self::is_character_allowed(chars[index]) {
                chars[pos as usize] = chars[index];
            } else {
                chars[pos as usize] = ' ';
            }
            if pos == 0 || chars[pos as usize] != ' ' || chars[(pos - 1) as usize] != ' ' {
                pos += 1;
            }
        }
        chars[pos as usize..].fill(' ');
    }

    pub(super) fn is_character_allowed(char: char) -> bool {
        (' '..='\u{7f}').contains(&char)
            || char == ' '
            || char == '\n'
            || char == '\t'
            || char == '£'
            || char == '€'
    }

    pub(super) fn replace_uppercases(chars: &mut [char], comparison: &[char]) {
        for index in 0..comparison.len() {
            if chars[index] != '*' && Self::is_uppercase_alpha(comparison[index]) {
                chars[index] = comparison[index];
            }
        }
    }

    pub(super) fn format_uppercases(chars: &mut [char]) {
        let mut flagged: bool = true;
        for char in chars {
            let value: char = *char;
            if !Self::is_alpha(value) {
                flagged = true;
            } else if flagged {
                if Self::is_lowercase_alpha(value) {
                    flagged = false;
                }
            } else if Self::is_uppercase_alpha(value) {
                *char = value.to_ascii_lowercase();
            }
        }
    }

    pub(super) fn get(chars: &[char], index: i32) -> char {
        if index >= 0 && (index as usize) < chars.len() {
            chars[index as usize]
        } else {
            '\u{0}'
        }
    }

    pub(super) fn from_code(code: i32) -> char {
        char::from_u32(code as u32).unwrap_or('\u{0}')
    }

    pub(super) fn index_of(haystack: &[char], needle: &[char], from: usize) -> Option<usize> {
        if needle.is_empty() || needle.len() > haystack.len().saturating_sub(from) {
            return None;
        }
        for index in from..=haystack.len() - needle.len() {
            if haystack[index..index + needle.len()] == *needle {
                return Some(index);
            }
        }
        None
    }

    pub(super) fn get_index(char: char) -> i32 {
        if Self::is_lowercase_alpha(char) {
            return char as i32 + 1 - 'a' as i32;
        } else if char == '\'' {
            return 28;
        } else if Self::is_numerical(char) {
            return char as i32 + 29 - '0' as i32;
        }
        27
    }

    pub(super) fn index_of_number(chars: &[char], offset: i32) -> i32 {
        let mut index: i32 = offset;
        while index >= 0 && (index as usize) < chars.len() {
            if Self::is_numerical(chars[index as usize]) {
                return index;
            }
            index += 1;
        }
        -1
    }

    pub(super) fn index_of_non_number(offset: i32, chars: &[char]) -> i32 {
        let mut index: i32 = offset;
        while index >= 0 && (index as usize) < chars.len() {
            if !Self::is_numerical(chars[index as usize]) {
                return index;
            }
            index += 1;
        }
        chars.len() as i32
    }

    fn char_value(char: char) -> Option<i32> {
        if Self::is_lowercase_alpha(char) {
            Some(char as i32 + 1 - 'a' as i32)
        } else if char == '\'' {
            Some(27)
        } else if Self::is_numerical(char) {
            Some(char as i32 + 28 - '0' as i32)
        } else if char == '\u{0}' {
            Some(0)
        } else {
            None
        }
    }

    pub(super) fn get_integer(chars: &[char]) -> i32 {
        if chars.len() > 6 {
            return 0;
        }
        let mut value: i32 = 0;
        for index in 0..chars.len() {
            let char: char = chars[chars.len() - index - 1];
            let Some(digit) = Self::char_value(char) else {
                return 0;
            };
            value = value * 38 + digit;
        }
        value
    }
}
