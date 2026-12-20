use super::store::{read_raw_table, read_table};
use super::worker::tables_sha256;
use super::*;

pub(super) fn read_on_demand_tables(versionlist: &JagFile) -> Option<OnDemandTables> {
    let versions = read_table(
        versionlist,
        &[
            "model_version",
            "anim_version",
            "midi_version",
            "map_version",
        ],
        2,
        read_g2,
    )?;
    let crcs = read_table(
        versionlist,
        &["model_crc", "anim_crc", "midi_crc", "map_crc"],
        4,
        read_g4,
    )?;
    let model_use = read_model_use(versionlist, versions[0].len());
    let (map_index, map_land, map_loc, map_free) = read_map_index(versionlist);
    let anim_frame_index = read_raw_table(versionlist, "anim_index", 2, read_g2);
    let midi_jingle = read_raw_table(versionlist, "midi_index", 1, read_g1);
    Some(OnDemandTables {
        versions,
        crcs,
        model_use,
        map_index,
        map_land,
        map_loc,
        map_free,
        anim_frame_index,
        midi_jingle,
    })
}

fn read_g1(packet: &mut Packet) -> i32 {
    packet.g1()
}

fn read_g2(packet: &mut Packet) -> i32 {
    packet.g2()
}

fn read_g4(packet: &mut Packet) -> i32 {
    packet.g4()
}

fn read_model_use(versionlist: &JagFile, count: usize) -> Vec<i32> {
    let Some(data) = versionlist.read("model_index") else {
        return Vec::new();
    };
    let mut values = Vec::with_capacity(count);
    for index in 0..count {
        values.push(data.get(index).copied().unwrap_or(0) as i32);
    }
    values
}

pub(super) fn make_hub_identity(
    bound: &Option<BoundHubIdentity<'_>>,
    tables: &OnDemandTables,
) -> Option<HubIdentity> {
    bound.as_ref().map(|identity| HubIdentity {
        transport: identity.transport,
        revision: identity.revision,
        cache_dir: identity.cache_dir.to_string(),
        content_id: identity.content_id.to_string(),
        file_store_dir: identity.file_store_dir.map(str::to_string),
        persist_dir: identity.persist_dir.map(str::to_string),
        tables_sha256: tables_sha256(&tables.versions, &tables.crcs),
        map_archive: identity.map_archive.clone(),
        cold_fill: identity.cold_fill_addrs.is_some(),
    })
}

fn read_map_index(versionlist: &JagFile) -> (Vec<i32>, Vec<i32>, Vec<i32>, Vec<i32>) {
    let Some(data) = versionlist.read("map_index") else {
        return (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    };
    let count = data.len() / 7;
    let mut buf = Packet::new(data);
    let mut index = Vec::with_capacity(count);
    let mut land = Vec::with_capacity(count);
    let mut loc = Vec::with_capacity(count);
    let mut free = Vec::with_capacity(count);
    for _ in 0..count {
        index.push(buf.g2());
        land.push(buf.g2());
        loc.push(buf.g2());
        free.push(buf.g1());
    }
    (index, land, loc, free)
}

pub(super) fn unwrap_shared_payload(payload: Arc<Vec<u8>>) -> Vec<u8> {
    match Arc::try_unwrap(payload) {
        Ok(payload) => payload,
        Err(payload) => (*payload).clone(),
    }
}
