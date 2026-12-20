// Port of `~/experiments/Server/webclient/src/wordfilter/WordFilter.ts` (~938 lines).
// Tables live in a process-wide `OnceLock` (campaign statics rule): `unpack` is
// idempotent and `filter` returns the input unchanged until the tables exist.
// Each private method is ported 1:1, including the TS control flow that is
// unreachable (the webclient reimplementation kept the Java structure with
// mangled state); those branches are marked so they are not "fixed" later.
use std::sync::OnceLock;

use crate::io::{JagFile, Packet};

mod bad_combinations;
mod domains;
mod emulation;
mod filters;
mod readers;
mod tld;
mod utils;

pub struct WordFilter;

#[derive(Default)]
pub(super) struct Tables {
    pub(super) tld_types: Vec<i32>,
    pub(super) tlds: Vec<Vec<i32>>,
    pub(super) bad_words: Vec<Vec<i32>>,
    pub(super) bad_combinations: Vec<Option<Vec<[i32; 2]>>>,
    pub(super) domains: Vec<Vec<i32>>,
    pub(super) fragments: Vec<i32>,
}

static TABLES: OnceLock<Tables> = OnceLock::new();

impl WordFilter {
    // prettier-ignore
    pub(super) const PERIOD: [i32; 3] = ['d' as i32, 'o' as i32, 't' as i32];
    // prettier-ignore
    pub(super) const AMPERSAT: [i32; 3] = ['(' as i32, 'a' as i32, ')' as i32];
    // prettier-ignore
    pub(super) const SLASH: [i32; 5] = ['s' as i32, 'l' as i32, 'a' as i32, 's' as i32, 'h' as i32];
    pub(super) const WHITELIST: [&str; 8] = [
        "cook", "cook's", "cooks", "seeks", "sheet", "woop", "woops", "faq",
    ];

    pub fn unpack(wordenc: &JagFile) {
        let _ = TABLES.get_or_init(|| {
            let mut tables = Tables::default();
            // TS assumes all four files exist and would throw on a missing
            // read; skip the table instead so a partial pack stays usable.
            if let Some(data) = wordenc.read("fragmentsenc.txt") {
                Self::read_fragments(&mut tables, &mut Packet::new(data));
            }
            if let Some(data) = wordenc.read("badenc.txt") {
                Self::read_bad_words(&mut tables, &mut Packet::new(data));
            }
            if let Some(data) = wordenc.read("domainenc.txt") {
                Self::read_domains(&mut tables, &mut Packet::new(data));
            }
            if let Some(data) = wordenc.read("tldlist.txt") {
                Self::read_tld(&mut tables, &mut Packet::new(data));
            }
            tables
        });
    }

    pub fn filter(input: &str) -> String {
        let Some(tables) = TABLES.get() else {
            return input.to_string();
        };
        let mut characters: Vec<char> = input.chars().collect();
        Self::format(&mut characters);
        let trimmed: String = characters.iter().collect::<String>().trim().to_string();
        let lowercase: String = trimmed.to_lowercase();
        let mut filtered: Vec<char> = lowercase.chars().collect();
        Self::filter_tlds(tables, &mut filtered);
        Self::filter_bad_words(tables, &mut filtered);
        Self::filter_domains(tables, &mut filtered);
        Self::filter_fragments(&mut filtered);
        let lowercase_chars: Vec<char> = lowercase.chars().collect();
        Self::apply_whitelist(&lowercase_chars, &mut filtered);
        let trimmed_chars: Vec<char> = trimmed.chars().collect();
        Self::replace_uppercases(&mut filtered, &trimmed_chars);
        Self::format_uppercases(&mut filtered);
        filtered.iter().collect::<String>().trim().to_string()
    }

    fn apply_whitelist(lowercase_chars: &[char], filtered: &mut [char]) {
        for word in Self::WHITELIST {
            let whitelisted: Vec<char> = word.chars().collect();
            let mut offset: i32 = -1;
            while let Some(found) =
                Self::index_of(lowercase_chars, &whitelisted, (offset + 1) as usize)
            {
                offset = found as i32;
                for (char_index, char) in whitelisted.iter().enumerate() {
                    filtered[char_index + offset as usize] = *char;
                }
            }
        }
    }
}
