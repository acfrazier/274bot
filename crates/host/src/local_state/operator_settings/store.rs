//! The operator script settings' SQL: the head row, the card rows and their decoding.

use super::*;

pub(super) fn read_head(conn: &Connection) -> Result<Option<Head>, SqlFailure> {
    conn.query_row(
        "SELECT version, encoded_bytes, card_count FROM operator_script_head WHERE id = 1",
        [],
        head_from_row,
    )
    .optional()
    .map_err(|error| sql::refused_by(error, "reading the operator script settings head"))
}

pub(super) fn head_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Head> {
    let raw = row
        .get_ref(0)?
        .as_blob()
        .map_err(|_| rusqlite::Error::InvalidQuery)?;
    let version = sql::decode_u64(raw).ok_or(rusqlite::Error::InvalidQuery)?;
    Ok(Head {
        version: StoreVersion::from_durable(version),
        used: bounded_count(row, 1)?,
        count: bounded_count(row, 2)?,
    })
}

pub(super) fn bounded_count(row: &rusqlite::Row<'_>, index: usize) -> rusqlite::Result<usize> {
    usize::try_from(row.get::<_, i64>(index)?).map_err(|_| rusqlite::Error::InvalidQuery)
}

pub(super) fn write_head(conn: &Connection, head: Head) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO operator_script_head (id, version, encoded_bytes, card_count) VALUES (1, ?1, ?2, ?3)
         ON CONFLICT (id) DO UPDATE SET version = excluded.version, encoded_bytes = excluded.encoded_bytes,
           card_count = excluded.card_count", params![sql::be(head.version.get()), head.used as i64, head.count as i64],
    )?;
    Ok(())
}

pub(super) fn read_cards(conn: &Connection, head: Head) -> Result<Snapshot, SqlFailure> {
    read_cards_rows(conn, head)
        .map_err(|error| sql::refused_by(error, "reading operator script settings"))
}

pub(super) fn read_cards_rows(conn: &Connection, head: Head) -> rusqlite::Result<Snapshot> {
    let mut stmt =
        conn.prepare("SELECT card_key, bag FROM operator_script_card ORDER BY card_key")?;
    let mut rows = stmt.query([])?;
    let mut cards = BTreeMap::new();
    while let Some(row) = rows.next()? {
        let bytes = row
            .get_ref(1)?
            .as_blob()
            .map_err(|_| rusqlite::Error::InvalidQuery)?;
        let bag = decode_bag(bytes)?;
        cards.insert(row.get(0)?, Arc::new(bag));
    }
    if cards.len() != head.count {
        return Err(rusqlite::Error::InvalidQuery);
    }
    Ok(Snapshot {
        version: head.version,
        cards,
    })
}

pub(super) fn decode_bag(bytes: &[u8]) -> rusqlite::Result<Bag> {
    serde_json::from_slice(bytes).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Blob, Box::new(error))
    })
}

pub(super) fn read_for_edit(conn: &Connection, card: &str) -> Result<Loaded<Card>, SqlFailure> {
    let head = read_head(conn)?.ok_or_else(|| {
        SqlFailure::refused(FailureReason::Schema, "operator settings head is missing")
    })?;
    let current = conn
        .query_row(
            "SELECT bag FROM operator_script_card WHERE card_key = ?1",
            [card],
            bag_row,
        )
        .optional()
        .map_err(|error| db_error(error, "reading an operator settings bag"))?;
    let (width, bag) = current.map_or((0, None), |(width, bag)| (width, Some(bag)));
    Ok(Loaded {
        head: head.version,
        observed: Some(Card { head, bag, width }),
    })
}

pub(super) fn bag_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<(usize, Arc<Bag>)> {
    let bytes = row
        .get_ref(0)?
        .as_blob()
        .map_err(|_| rusqlite::Error::InvalidQuery)?;
    Ok((bytes.len(), Arc::new(decode_bag(bytes)?)))
}
