use super::WordFilter;

impl WordFilter {
    pub(super) fn get_emulated_bad_char_len(
        next_char: char,
        bad_char: char,
        current_char: char,
    ) -> i32 {
        if bad_char == current_char {
            return 1;
        }
        if ('a'..='m').contains(&bad_char) {
            return Self::get_emulated_bad_char_len_a_to_m(next_char, bad_char, current_char);
        }
        if ('n'..='z').contains(&bad_char) {
            return Self::get_emulated_bad_char_len_n_to_z(next_char, bad_char, current_char);
        }
        if bad_char.is_ascii_digit() {
            return Self::get_emulated_bad_char_len_digit(next_char, bad_char, current_char);
        }
        Self::get_emulated_bad_char_len_special(next_char, bad_char, current_char)
    }

    fn get_emulated_bad_char_len_a_to_m(
        next_char: char,
        bad_char: char,
        current_char: char,
    ) -> i32 {
        match bad_char {
            'a'..='i' | 'l' => Self::emulated_a_to_i_l(next_char, bad_char, current_char),
            _ => 0,
        }
    }

    fn emulated_a_to_i_l(next_char: char, bad_char: char, current_char: char) -> i32 {
        match bad_char {
            'a'..='f' => Self::emulated_a_to_f(next_char, bad_char, current_char),
            'g'..='i' | 'l' => Self::emulated_g_to_i_l(current_char, bad_char),
            _ => 0,
        }
    }

    fn emulated_a_to_f(next_char: char, bad_char: char, current_char: char) -> i32 {
        match bad_char {
            'a' => Self::emulated_a(next_char, current_char),
            'b' => Self::emulated_b(next_char, current_char),
            'c' => Self::emulated_c(current_char),
            'd' => Self::emulated_d(next_char, current_char),
            'e' => Self::emulated_e(current_char),
            'f' => Self::emulated_f(next_char, current_char),
            _ => 0,
        }
    }

    fn emulated_g_to_i_l(current_char: char, bad_char: char) -> i32 {
        match bad_char {
            'g' => Self::emulated_g(current_char),
            'h' => Self::emulated_h(current_char),
            'i' => Self::emulated_i(current_char),
            'l' => Self::emulated_l(current_char),
            _ => 0,
        }
    }

    fn emulated_a(next_char: char, current_char: char) -> i32 {
        if current_char != '4' && current_char != '@' && current_char != '^' {
            if current_char == '/' && next_char == '\\' {
                return 2;
            }
            return 0;
        }
        1
    }

    fn emulated_b(next_char: char, current_char: char) -> i32 {
        if current_char != '6' && current_char != '8' {
            if current_char == '1' && next_char == '3' {
                return 2;
            }
            return 0;
        }
        1
    }

    fn emulated_c(current_char: char) -> i32 {
        if current_char != '(' && current_char != '<' && current_char != '{' && current_char != '['
        {
            return 0;
        }
        1
    }

    fn emulated_d(next_char: char, current_char: char) -> i32 {
        if current_char == '[' && next_char == ')' {
            return 2;
        }
        0
    }

    fn emulated_e(current_char: char) -> i32 {
        if current_char != '3' && current_char != '€' {
            return 0;
        }
        1
    }

    fn emulated_f(next_char: char, current_char: char) -> i32 {
        if current_char == 'p' && next_char == 'h' {
            return 2;
        }
        if current_char == '£' {
            return 1;
        }
        0
    }

    fn emulated_g(current_char: char) -> i32 {
        if current_char != '9' && current_char != '6' {
            return 0;
        }
        1
    }

    fn emulated_h(current_char: char) -> i32 {
        if current_char == '#' {
            return 1;
        }
        0
    }

    fn emulated_i(current_char: char) -> i32 {
        if current_char != 'y'
            && current_char != 'l'
            && current_char != 'j'
            && current_char != '1'
            && current_char != '!'
            && current_char != ':'
            && current_char != ';'
            && current_char != '|'
        {
            return 0;
        }
        1
    }

    fn emulated_l(current_char: char) -> i32 {
        if current_char != '1' && current_char != '|' && current_char != 'i' {
            return 0;
        }
        1
    }

    fn get_emulated_bad_char_len_n_to_z(
        next_char: char,
        bad_char: char,
        current_char: char,
    ) -> i32 {
        match bad_char {
            'n' | 'p' | 'q' | 'r' | 'y' | 'z' => 0,
            'o' => Self::emulated_o(next_char, current_char),
            's' => Self::emulated_s(current_char),
            't' => Self::emulated_t(current_char),
            'u' | 'v' => Self::emulated_u_v(next_char, bad_char, current_char),
            'w' => Self::emulated_w(next_char, current_char),
            'x' => Self::emulated_x(next_char, current_char),
            _ => 0,
        }
    }

    fn emulated_o(next_char: char, current_char: char) -> i32 {
        if current_char != '0' && current_char != '*' {
            if (current_char != '(' || next_char != ')')
                && (current_char != '[' || next_char != ']')
                && (current_char != '{' || next_char != '}')
                && (current_char != '<' || next_char != '>')
            {
                return 0;
            }
            return 2;
        }
        1
    }

    fn emulated_s(current_char: char) -> i32 {
        if current_char != '5' && current_char != 'z' && current_char != '$' && current_char != '2'
        {
            return 0;
        }
        1
    }

    fn emulated_t(current_char: char) -> i32 {
        if current_char != '7' && current_char != '+' {
            return 0;
        }
        1
    }

    fn emulated_u_v(next_char: char, bad_char: char, current_char: char) -> i32 {
        if bad_char == 'u' && current_char == 'v' {
            return 1;
        }
        if (current_char != '\\' || next_char != '/')
            && (current_char != '\\' || next_char != '|')
            && (current_char != '|' || next_char != '/')
        {
            return 0;
        }
        2
    }

    fn emulated_w(next_char: char, current_char: char) -> i32 {
        if current_char == 'v' && next_char == 'v' {
            return 2;
        }
        0
    }

    fn emulated_x(next_char: char, current_char: char) -> i32 {
        if (current_char != ')' || next_char != '(')
            && (current_char != '}' || next_char != '{')
            && (current_char != ']' || next_char != '[')
            && (current_char != '>' || next_char != '<')
        {
            return 0;
        }
        2
    }

    fn get_emulated_bad_char_len_digit(next_char: char, bad_char: char, current_char: char) -> i32 {
        match bad_char {
            '0' => {
                if current_char == 'o' || current_char == 'O' {
                    1
                } else if (current_char != '(' || next_char != ')')
                    && (current_char != '{' || next_char != '}')
                    && (current_char != '[' || next_char != ']')
                {
                    0
                } else {
                    2
                }
            }
            '1' if current_char == 'l' => 1,
            _ => 0,
        }
    }

    fn get_emulated_bad_char_len_special(
        _next_char: char,
        bad_char: char,
        current_char: char,
    ) -> i32 {
        match bad_char {
            ',' if current_char == '.' => 1,
            '.' if current_char == ',' => 1,
            '!' if current_char == 'i' => 1,
            _ => 0,
        }
    }
}
