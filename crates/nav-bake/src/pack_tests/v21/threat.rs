use nav_planner::pack::{PackError, SectionId};

use super::container::map_section;

fn read_u32(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}

fn write_u16(bytes: &mut [u8], at: usize, value: u16) {
    bytes[at..at + 2].copy_from_slice(&value.to_le_bytes());
}

fn write_u32(bytes: &mut [u8], at: usize, value: u32) {
    bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

fn mutate_threats(pack: &[u8], mutate: impl FnOnce(&mut [u8])) -> Vec<u8> {
    map_section(pack, SectionId(*b"THRT"), |body| {
        let mut changed = body.to_vec();
        mutate(&mut changed);
        changed
    })
}

#[test]
fn an_empty_threat_section_decodes_to_no_envelopes() {
    use super::super::{decode, zone_table_pack_fixture};

    let (bytes, _) = zone_table_pack_fixture();
    let (_, graph, _) = decode(&bytes).unwrap();
    assert!(graph
        .zones
        .as_ref()
        .expect("ZONE remains present")
        .threat_envelopes()
        .is_empty());
}

#[test]
fn threat_section_rejects_bad_zone_indexes_word_counts_and_envelope_counts() {
    use super::super::{decode, threat_zone_pack_fixture};

    let (bytes, _) = threat_zone_pack_fixture();
    let section = super::container::sections(&bytes)
        .into_iter()
        .find(|section| section.id == SectionId(*b"THRT"))
        .expect("THRT section exists")
        .body;
    assert_eq!(read_u32(&section, 0), 2);
    let first_record = 4;
    let second_record = first_record + 30;

    let bad_zone = mutate_threats(&bytes, |thrt| {
        write_u16(thrt, first_record, 99);
    });
    assert!(matches!(decode(&bad_zone), Err(PackError::BadLength(_))));

    let wrong_word_count = mutate_threats(&bytes, |thrt| {
        write_u32(thrt, first_record + 18, 2);
    });
    assert!(matches!(
        decode(&wrong_word_count),
        Err(PackError::BadLength(_))
    ));

    let too_many = map_section(&bytes, SectionId::THRT, |thrt| {
        let mut changed = thrt.to_vec();
        write_u32(&mut changed, 0, 4);
        changed.extend_from_slice(&thrt[first_record..]);
        changed
    });
    assert!(
        matches!(decode(&too_many), Err(PackError::BadLength(message))
        if message == "zone threat envelope count exceeds zone count")
    );

    let bad_bounds = mutate_threats(&bytes, |thrt| {
        thrt[first_record + 2..first_record + 6].copy_from_slice(&4i32.to_le_bytes());
    });
    assert!(matches!(decode(&bad_bounds), Err(PackError::BadLength(_))));

    // The decoder still validates uniqueness and zone-kind compatibility after
    // it has read an otherwise well-shaped envelope.
    let duplicate_zone = mutate_threats(&bytes, |thrt| {
        write_u16(thrt, second_record, 0);
    });
    assert!(matches!(
        decode(&duplicate_zone),
        Err(PackError::BadLength(_))
    ));
    let hazard_zone = mutate_threats(&bytes, |thrt| {
        write_u16(thrt, first_record, 2);
    });
    assert!(matches!(decode(&hazard_zone), Err(PackError::BadLength(_))));
}
