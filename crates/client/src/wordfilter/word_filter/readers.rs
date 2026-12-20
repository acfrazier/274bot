use super::Tables;
use super::WordFilter;

impl WordFilter {
    pub(super) fn read_tld(tables: &mut Tables, packet: &mut crate::io::Packet) {
        let count: i32 = packet.g4();
        for _ in 0..count {
            tables.tld_types.push(packet.g1());
            let length: i32 = packet.g1();
            let mut chars: Vec<i32> = Vec::with_capacity(length as usize);
            for _ in 0..length {
                chars.push(packet.g1());
            }
            tables.tlds.push(chars);
        }
    }

    pub(super) fn read_bad_words(tables: &mut Tables, packet: &mut crate::io::Packet) {
        let count: i32 = packet.g4();
        for _ in 0..count {
            let length: i32 = packet.g1();
            let mut chars: Vec<i32> = Vec::with_capacity(length as usize);
            for _ in 0..length {
                chars.push(packet.g1());
            }
            tables.bad_words.push(chars);
            let combo_count: i32 = packet.g1();
            let mut combos: Vec<[i32; 2]> = Vec::with_capacity(combo_count as usize);
            for _ in 0..combo_count {
                combos.push([packet.g1b(), packet.g1b()]);
            }
            if combos.is_empty() {
                tables.bad_combinations.push(None);
            } else {
                tables.bad_combinations.push(Some(combos));
            }
        }
    }

    pub(super) fn read_domains(tables: &mut Tables, packet: &mut crate::io::Packet) {
        let count: i32 = packet.g4();
        for _ in 0..count {
            let length: i32 = packet.g1();
            let mut chars: Vec<i32> = Vec::with_capacity(length as usize);
            for _ in 0..length {
                chars.push(packet.g1());
            }
            tables.domains.push(chars);
        }
    }

    pub(super) fn read_fragments(tables: &mut Tables, packet: &mut crate::io::Packet) {
        let count: i32 = packet.g4();
        tables.fragments = Vec::with_capacity(count as usize);
        for _ in 0..count {
            tables.fragments.push(packet.g2());
        }
    }
}
