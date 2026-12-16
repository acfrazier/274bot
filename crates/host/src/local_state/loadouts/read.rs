//! Loadout reads: the head row, the chunked row bodies and their verification.

use super::*;

pub(in crate::local_state) fn load(
    conn: &Connection,
    name: &str,
    known: Option<&Cached>,
) -> Result<Loaded<Cached>, SqlFailure> {
    let head = conn
        .query_row(
            "SELECT version,digest,unreadable,lossy FROM loadout_head WHERE store=?1",
            [name],
            |row| {
                Ok((
                    row.get::<_, Vec<u8>>(0)?,
                    row.get::<_, Option<Vec<u8>>>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, i64>(3)?,
                ))
            },
        )
        .optional()
        .map_err(|error| db_error(error, "reading the loadout head"))?;
    let Some((version, digest, unreadable, lossy)) = head else {
        return Ok(Loaded {
            head: StoreVersion::INITIAL,
            observed: None,
        });
    };
    let (version, digest, rewrite) = decode_head(version, digest, unreadable, lossy)?;
    if known.is_some_and(|known| {
        known.version == version && known.digest == digest && known.rewrite == rewrite
    }) {
        return Ok(Loaded {
            head: version,
            observed: None,
        });
    }
    let StoredRows {
        rows,
        legacy_unassigned,
    } = read_loadout_rows(conn, name)?;
    let (written_len, actual_digest) = files::loadouts_fingerprint(&rows).map_err(|_| damaged())?;
    validate_rows(&rows).map_err(|_| damaged())?;
    verify_digest(digest, actual_digest, &rows, &legacy_unassigned)?;
    Ok(Loaded {
        head: version,
        observed: Some(Cached {
            version,
            at: DurableTimestamp::now(),
            snapshot: LeaseSnapshot::loadouts(rows),
            preferences: None,
            refreshed_at: Instant::now(),
            digest,
            durable: true,
            written_len,
            rewrite,
        }),
    })
}

fn decode_head(
    version: Vec<u8>,
    digest: Option<Vec<u8>>,
    unreadable: i64,
    lossy: i64,
) -> Result<(StoreVersion, Option<ContentDigest>, Rewrite), SqlFailure> {
    let version = StoreVersion::from_durable(sql::decode_u64(&version).ok_or_else(damaged)?);
    let digest: Option<ContentDigest> = digest.map(decode_digest).transpose()?;
    let (unreadable, lossy) = (
        usize::try_from(unreadable).map_err(|_| damaged())?,
        usize::try_from(lossy).map_err(|_| damaged())?,
    );
    let rewrite = if unreadable == 0 && lossy == 0 {
        Rewrite::Lossless
    } else {
        Rewrite::Refused { unreadable, lossy }
    };
    Ok((version, digest, rewrite))
}

fn decode_digest(bytes: Vec<u8>) -> Result<ContentDigest, SqlFailure> {
    bytes.try_into().map_err(|_| damaged())
}

#[derive(Serialize)]
struct Wire031<'a> {
    name: &'a str,
    worn: &'a BTreeMap<String, String>,
    carry: &'a [CarryEntry],
    #[serde(skip_serializing_if = "slice_empty")]
    unassigned: &'a [String],
}

fn slice_empty(value: &[String]) -> bool {
    value.is_empty()
}

fn verify_digest(
    stored: Option<ContentDigest>,
    actual: ContentDigest,
    rows: &[Loadout],
    legacy_unassigned: &[(usize, Vec<String>)],
) -> Result<(), SqlFailure> {
    let Some(stored) = stored else {
        return if rows.is_empty() {
            Ok(())
        } else {
            Err(damaged())
        };
    };
    if stored == actual {
        return Ok(());
    }
    if !legacy_unassigned.is_empty()
        && legacy_unassigned_digest(rows, legacy_unassigned).is_ok_and(|legacy| stored == legacy)
    {
        return Ok(());
    }
    Err(damaged())
}

fn legacy_unassigned_digest(
    rows: &[Loadout],
    legacy_unassigned: &[(usize, Vec<String>)],
) -> Result<ContentDigest, serde_json::Error> {
    let mut cursor = 0usize;
    let wire: Vec<Wire031<'_>> = rows
        .iter()
        .enumerate()
        .map(|(index, row)| {
            let unassigned = match legacy_unassigned.get(cursor) {
                Some((pos, items)) if *pos == index => {
                    cursor += 1;
                    items.as_slice()
                }
                _ => &[],
            };
            Wire031 {
                name: &row.name,
                worn: &row.worn,
                carry: &row.carry,
                unassigned,
            }
        })
        .collect();
    files::hash_json(&wire)
}

struct StoredRows {
    rows: Vec<Loadout>,
    legacy_unassigned: Vec<(usize, Vec<String>)>,
}

fn decode_row_header(row: &rusqlite::Row<'_>, expected: usize) -> Result<String, SqlFailure> {
    let position =
        usize::try_from(row.get::<_, i64>(0).map_err(|_| damaged())?).map_err(|_| damaged())?;
    if position != expected || expected == files::MAX_LOADOUT_ROWS {
        return Err(damaged());
    }
    row.get(1).map_err(|_| damaged())
}

fn read_loadout_rows(conn: &Connection, name: &str) -> Result<StoredRows, SqlFailure> {
    let mut query = conn
        .prepare(
            "SELECT position,name FROM loadout_row WHERE store=?1 AND chunk=0 ORDER BY position",
        )
        .map_err(|error| db_error(error, "reading loadout rows"))?;
    let mut stored = query
        .query([name])
        .map_err(|error| db_error(error, "reading loadout rows"))?;
    let mut rows = Vec::new();
    let mut legacy_unassigned = Vec::new();
    let mut chunks = conn
        .prepare("SELECT chunk,body FROM loadout_row WHERE store=?1 AND position=?2 ORDER BY chunk")
        .map_err(|error| db_error(error, "reading loadout body chunks"))?;
    let mut buffer = Vec::with_capacity(BODY_CHUNK_BYTES);
    while let Some(row) = stored
        .next()
        .map_err(|error| db_error(error, "reading loadout rows"))?
    {
        let position = rows.len();
        let row_name = decode_row_header(row, position)?;
        let gear = read_gear(&mut chunks, name, position, &mut buffer)?;
        if !gear.unassigned.is_empty() {
            legacy_unassigned.push((position, gear.unassigned));
        }
        rows.push(Loadout {
            name: row_name,
            worn: gear.worn,
            carry: gear.carry,
        });
    }
    Ok(StoredRows {
        rows,
        legacy_unassigned,
    })
}

fn read_gear(
    chunks: &mut rusqlite::Statement<'_>,
    name: &str,
    position: usize,
    buffer: &mut Vec<u8>,
) -> Result<Gear, SqlFailure> {
    buffer.clear();
    let mut reader = BodyReader {
        rows: chunks
            .query(params![name, position as i64])
            .map_err(|error| db_error(error, "reading loadout body chunks"))?,
        buffer,
        offset: 0,
        chunk: 0,
        error: None,
    };
    let gear = serde_json::from_reader::<_, Gear>(&mut reader);
    if let Some(error) = reader.error {
        return Err(db_error(error, "reading loadout body chunks"));
    }
    gear.map_err(|_| damaged())
}

impl Db {
    pub(in crate::local_state) fn read_loadout_list(
        &mut self,
        key: &StoreKey,
        known: Option<&Cached>,
    ) -> Result<Option<Cached>, SqlFailure> {
        self.open_for_domain()?;
        let mut result = self.read_loadout_open(key, known);
        self.after_failure(&mut result);
        result
    }

    pub(in crate::local_state) fn read_loadout_open(
        &mut self,
        key: &StoreKey,
        known: Option<&Cached>,
    ) -> Result<Option<Cached>, SqlFailure> {
        let conn = self.conn.as_mut().ok_or_else(sql::closed)?;
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Deferred)
            .map_err(|error| db_error(error, "starting a loadout read"))?;
        let loaded = load(&tx, &key.loadout_name(), known)?;
        tx.commit()
            .map_err(|error| db_error(error, "ending a loadout read"))?;
        if loaded.head != StoreVersion::INITIAL || known.is_some_and(|known| !known.durable) {
            return Ok(loaded.observed);
        }
        Ok(Some(Cached {
            version: StoreVersion::INITIAL,
            at: DurableTimestamp::now(),
            snapshot: LeaseSnapshot::loadouts(Vec::new()),
            preferences: None,
            refreshed_at: Instant::now(),
            digest: None,
            durable: false,
            written_len: 0,
            rewrite: Rewrite::Lossless,
        }))
    }
}
