use super::*;
use client::io::cache_289::synthetic_jag;

fn config(locs: &[&[u8]], floors: &[u8]) -> JagFile {
    let mut data = (locs.len() as u16).to_be_bytes().to_vec();
    let mut index = data.clone();
    for record in locs {
        data.extend_from_slice(record);
        index.extend_from_slice(&(record.len() as u16).to_be_bytes());
    }
    JagFile::new(synthetic_jag(&[
        ("loc.dat", &data),
        ("loc.idx", &index),
        ("flo.dat", floors),
    ]))
}
fn indexed_members(records: &[&[u8]]) -> (Vec<u8>, Vec<u8>) {
    let count = u16::try_from(records.len()).unwrap();
    let mut data = count.to_be_bytes().to_vec();
    let mut index = data.clone();
    for record in records {
        data.extend_from_slice(record);
        index.extend_from_slice(&u16::try_from(record.len()).unwrap().to_be_bytes());
    }
    (data, index)
}

fn catalogue_config(locations: &[&[u8]], npcs: &[&[u8]]) -> JagFile {
    let (loc_dat, loc_idx) = indexed_members(locations);
    let (npc_dat, npc_idx) = indexed_members(npcs);
    JagFile::new(synthetic_jag(&[
        ("loc.dat", &loc_dat),
        ("loc.idx", &loc_idx),
        ("npc.dat", &npc_dat),
        ("npc.idx", &npc_idx),
    ]))
}

#[test]
fn revision_377_locs_use_indexed_records_and_native_active_postpass() {
    let jag = config(
        &[
            &[14, 2, 15, 3, 68, 0, 7, 77, 255, 255, 0, 1, 0, 255, 255, 0],
            &[1, 1, 0, 42, 10, 0],
            &[30, b'h', b'i', b'd', b'd', b'e', b'n', 10, 0],
            &[19, 0, 5, 1, 0, 42, 0],
        ],
        &[0, 1, 0],
    );
    let locs = load_raster_locs(377, &jag).unwrap();
    assert_eq!(locs.len(), 4);
    assert_eq!(
        (locs[0].width, locs[0].length, locs[0].mapscene),
        (2, 3, Some(7))
    );
    assert!(!locs[0].active);
    assert!(locs[1].active);
    assert!(
        locs[2].active,
        "an allocated hidden-action array activates the loc"
    );
    assert!(!locs[3].active, "opcode 19 suppresses the model postpass");
}

#[test]
fn revision_377_floors_keep_unjittered_hsl_and_opcode_seven_chroma() {
    let jag = config(
        &[&[0]],
        &[0, 2, 1, 255, 0, 0, 2, 4, 0, 1, 0, 255, 0, 7, 0, 0, 255, 0],
    );
    let floors = load_floor_definitions(377, &jag).unwrap();
    assert_eq!(floors.len(), 2);
    let red = floors[0];
    assert_eq!((red.colour, red.texture), (0xff0000, Some(4)));
    assert_eq!(
        (red.saturation, red.lightness, red.chroma, red.underlay_hue),
        (255, 127, 255, 0)
    );
    let green = floors[1];
    assert_eq!((green.colour, green.texture), (0x00ff00, None));
    assert_eq!(
        (
            green.saturation,
            green.lightness,
            green.chroma,
            green.underlay_hue
        ),
        (255, 127, 85, 85)
    );
}

#[test]
fn revision_377_rejects_malformed_definitions_without_partial_results() {
    for record in [&[14][..], &[0, 0], &[255, 0], &[14, 0, 0]] {
        assert!(load_raster_locs(377, &config(&[record], &[0, 1, 0])).is_err());
    }
    for floors in [&[0, 1, 1, 255][..], &[0, 1, 0, 0], &[0, 1, 255, 0], &[0, 0]] {
        assert!(load_floor_definitions(377, &config(&[&[0]], floors)).is_err());
    }
    for (data, index) in [
        (&[0, 2, 0][..], &[0, 1, 0, 1][..]),
        (&[0, 1, 0], &[0, 1, 0, 2]),
        (&[0, 1, 0, 0], &[0, 1, 0, 1]),
        (&[0, 1, 0], &[0, 1, 0, 1, 0]),
        (&[0, 0], &[0, 0]),
    ] {
        let jag = JagFile::new(synthetic_jag(&[("loc.dat", data), ("loc.idx", index)]));
        assert!(load_raster_locs(377, &jag).is_err());
    }
    let empty = JagFile::new(synthetic_jag(&[]));
    assert!(load_raster_locs(377, &empty).is_err());
    assert!(load_floor_definitions(377, &empty).is_err());
    assert!(load_raster_locs(378, &empty).is_err());
    assert!(load_floor_definitions(378, &empty).is_err());
}
#[test]
fn revision_377_catalogue_locations_normalize_names_and_keep_cache_slots() {
    let jag = catalogue_config(
        &[
            &[60, 0, 5, 0],
            &[
                2, b'B', b'a', b'n', b'k', 10, 14, 2, 15, 3, 30, b'T', b'a', b'k', b'e', 10, 31,
                b'O', b'p', b'e', b'n', 10, 32, b'S', b'e', b'a', b'r', b'c', b'h', 10, 33, b'P',
                b'u', b's', b'h', 10, 34, b'U', b's', b'e', 10, 60, 0, 6, 77, 255, 255, 255, 255,
                0, 255, 255, 0,
            ],
        ],
        &[&[0]],
    );
    let locs = load_catalogue_locs(377, &jag).unwrap();
    assert_eq!(locs.len(), 2);
    assert_eq!(locs[0].name, "");
    assert_eq!(locs[0].mapfunction, Some(5));
    assert_eq!(locs[1].name, "Bank");
    assert_eq!((locs[1].width, locs[1].length), (2, 3));
    assert_eq!(
        locs[1].operations,
        [
            Some("Take".to_string()),
            Some("Open".to_string()),
            Some("Search".to_string()),
            Some("Push".to_string()),
            Some("Use".to_string()),
        ]
    );
    assert_eq!(locs[1].mapfunction, Some(6));
}

#[test]
fn revision_377_catalogue_npcs_normalize_names_and_keep_cache_slots() {
    let jag = catalogue_config(
        &[&[0]],
        &[
            &[0],
            &[
                2, b'G', b'u', b'i', b'd', b'e', 10, 30, b'T', b'a', b'l', b'k', 10, 31, b'T',
                b'r', b'a', b'd', b'e', 10, 32, b'S', b'e', b'a', b'r', b'c', b'h', 10, 33, b'F',
                b'o', b'l', b'l', b'o', b'w', 10, 34, b'A', b't', b't', b'a', b'c', b'k', 10, 0,
            ],
        ],
    );
    let npcs = load_catalogue_npcs(377, &jag).unwrap();
    assert_eq!(npcs.len(), 2);
    assert_eq!(npcs[0].name, "");
    assert_eq!(npcs[1].name, "Guide");
    assert_eq!(
        npcs[1].operations,
        [
            Some("Talk".to_string()),
            Some("Trade".to_string()),
            Some("Search".to_string()),
            Some("Follow".to_string()),
            Some("Attack".to_string()),
        ]
    );
}

#[test]
fn revision_377_catalogue_definitions_reject_malformed_tables() {
    for loc in [&[255, 0][..], &[14, 0, 0], &[60, 0, 5, 0, 0]] {
        let jag = catalogue_config(&[loc], &[&[0]]);
        assert!(load_catalogue_locs(377, &jag).is_err());
    }
    for npc in [&[255, 0][..], &[30, b'T', 0, 0, 0]] {
        let jag = catalogue_config(&[&[0]], &[npc]);
        assert!(load_catalogue_npcs(377, &jag).is_err());
    }
    let mismatch = JagFile::new(synthetic_jag(&[
        ("loc.dat", &[0, 1, 0]),
        ("loc.idx", &[0, 2, 1, 0]),
        ("npc.dat", &[0, 1, 0]),
        ("npc.idx", &[0, 2, 1, 0]),
    ]));
    assert!(load_catalogue_locs(377, &mismatch).is_err());
    assert!(load_catalogue_npcs(377, &mismatch).is_err());

    let empty = JagFile::new(synthetic_jag(&[]));
    assert!(load_catalogue_locs(377, &empty).is_err());
    assert!(load_catalogue_npcs(377, &empty).is_err());
}
