//! Profile row and vault binding writes: the queued job runner, the write
//! transactions and their row encoding.

use super::*;

pub(super) fn run_profile_job<T, E>(
    db: &mut Db,
    op: &mut impl FnMut(&mut Db) -> Result<Result<T, E>, SqlFailure>,
    done: &mpsc::SyncSender<Result<T, E>>,
    map_run: &impl Fn(ProfileSqlError) -> E,
) -> Result<(), SqlFailure> {
    let mut result = db.open_for_domain().and_then(|()| op(db));
    db.after_failure(&mut result);
    match result {
        Ok(value) => {
            let _ = done.try_send(value);
            Ok(())
        }
        Err(SqlFailure::Wait(cause)) => Err(SqlFailure::Wait(cause)),
        Err(SqlFailure::Refused { reason, detail }) => {
            let error = if reason == FailureReason::Dirty {
                ProfileSqlError::NeedsUnlock(detail.to_string())
            } else {
                ProfileSqlError::Refused(detail.to_string())
            };
            let _ = done.try_send(Err(map_run(error)));
            Ok(())
        }
    }
}

pub(super) fn read_profile_state(
    db: &mut Db,
    server: &str,
    component: &str,
) -> Result<ProfileState, SqlFailure> {
    let conn = db.conn.as_ref().ok_or_else(sql::closed)?;
    let tx = conn
        .unchecked_transaction()
        .map_err(|e| db_error(e, "reading profiles"))?;
    let state = with_settings_limit(&tx, || read_state(&tx, server, component))?;
    tx.commit()
        .map_err(|e| db_error(e, "ending the profile read"))?;
    Ok(state)
}

pub(super) fn mark_present(
    tx: &Transaction<'_>,
    server: &str,
    _component: &str,
) -> Result<(), SqlFailure> {
    tx.execute(
        "UPDATE vault_binding SET absent_ok = 0 WHERE server = ?1",
        [server],
    )
    .map_err(|e| db_error(e, "recording a vault"))?;
    Ok(())
}

pub(super) fn clear_reset(
    tx: &Transaction<'_>,
    server: &str,
    _component: &str,
) -> Result<(), SqlFailure> {
    tx.execute(
        "UPDATE vault_binding SET reset_image = NULL WHERE server = ?1",
        [server],
    )
    .map_err(|e| db_error(e, "cancelling a vault reset"))?;
    Ok(())
}

pub(super) fn prepare_reset_row(
    tx: &Transaction<'_>,
    server: &str,
    component: &str,
    digest: FileDigest,
) -> Result<(), SqlFailure> {
    insert_binding(tx, server, component)?;
    tx.execute(
        "UPDATE vault_binding SET reset_image = ?2 WHERE server = ?1",
        params![server, digest],
    )
    .map_err(|e| db_error(e, "preparing a vault reset"))?;
    Ok(())
}

pub(super) fn reset_profile_rows(
    db: &mut Db,
    server: &str,
    component: &str,
) -> Result<(), SqlFailure> {
    write(db, "resetting profile rows", sql::DB_TOTAL_PAGES, |tx| {
        reset_rows(tx, server, component)
    })
}

pub(super) fn reset_rows(
    tx: &Transaction<'_>,
    server: &str,
    component: &str,
) -> Result<(), SqlFailure> {
    check_binding(tx, server, component)?;
    insert_binding(tx, server, component)?;
    tx.execute("DELETE FROM profile_row WHERE server = ?1", [server])
        .map_err(|e| db_error(e, "resetting profile rows"))?;
    tx.execute("UPDATE vault_binding SET absent_ok = 1, image_before = NULL,                             image_after = NULL, reset_image = NULL WHERE server = ?1", [server])
        .map_err(|e| db_error(e, "clearing the vault binding image"))?;
    Ok(())
}

pub(super) fn write_bound(
    db: &mut Db,
    what: &str,
    server: &str,
    component: &str,
    f: &impl Fn(&Transaction<'_>, &str, &str) -> Result<(), SqlFailure>,
) -> Result<(), SqlFailure> {
    write(db, what, 16, |tx| {
        check_binding(tx, server, component)?;
        f(tx, server, component)
    })
}

pub(super) fn save_profile_rows(
    db: &mut Db,
    server: &str,
    component: &str,
    changes: &[RowChange],
    image: Option<WriteImage>,
) -> Result<(), SqlFailure> {
    write(db, "saving profile rows", sql::DB_TOTAL_PAGES, |tx| {
        save_rows_limited(tx, server, component, changes, image)
    })
}

pub(super) fn save_rows_limited(
    tx: &Transaction<'_>,
    server: &str,
    component: &str,
    changes: &[RowChange],
    image: Option<WriteImage>,
) -> Result<(), SqlFailure> {
    with_settings_limit(tx, || save_rows(tx, server, component, changes, image))
}

pub(super) fn save_rows(
    tx: &Transaction<'_>,
    server: &str,
    component: &str,
    changes: &[RowChange],
    image: Option<WriteImage>,
) -> Result<(), SqlFailure> {
    check_binding(tx, server, component)?;
    insert_binding(tx, server, component)?;
    let binding = binding_of(tx, server)?.ok_or_else(damaged)?;
    if binding.reset_image.is_some()
        || image
            .zip(binding.image)
            .is_some_and(|(next, current)| next.before != current.after)
    {
        return Err(SqlFailure::refused(
            FailureReason::Dirty,
            "The vault changed. Unlock it again before saving.",
        ));
    }
    let mut uid_high = binding.uid_high;
    for change in changes {
        apply_row_change(tx, server, change, &mut uid_high)?;
    }
    if let Some(image) = image {
        tx.execute("UPDATE vault_binding SET uid_high = ?2, image_before = ?3, image_after = ?4 WHERE server = ?1",
            params![server, uid_high, image.before, image.after])
            .map_err(|e| db_error(e, "recording the committed vault image"))?;
    } else if uid_high != binding.uid_high {
        tx.execute(
            "UPDATE vault_binding SET uid_high = ?2 WHERE server = ?1",
            params![server, uid_high],
        )
        .map_err(|e| db_error(e, "recording the profile uid high-water"))?;
    }
    Ok(())
}

pub(super) fn apply_row_change(
    tx: &Transaction<'_>,
    server: &str,
    change: &RowChange,
    uid_high: &mut i64,
) -> Result<(), SqlFailure> {
    let altered = match change {
        RowChange::Remove(account) => tx.execute(
            "DELETE FROM profile_row WHERE server = ?1 AND account = ?2",
            params![server, account],
        ),
        RowChange::Add(row) => {
            *uid_high = (*uid_high).max(i64::from(row.uid));
            tx.execute(
                "INSERT INTO profile_row (server, account, username, uid, settings) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![server, row.account, row.username, row.uid, row.settings],
            )
        }
        RowChange::Update(row) => tx.execute(
            "UPDATE profile_row SET settings = ?5 WHERE server = ?1 AND account = ?2 AND username = ?3 AND uid = ?4",
            params![server, row.account, row.username, row.uid, row.settings],
        ),
    }
    .map_err(|e| db_error(e, "saving a profile row"))?;
    if altered != 1 {
        return Err(SqlFailure::refused(
            FailureReason::Dirty,
            "A saved profile changed. Unlock the vault again.",
        ));
    }
    Ok(())
}

pub(super) fn stored_profile(row: &rusqlite::Row<'_>) -> Result<StoredProfile, SqlFailure> {
    let bytes = row
        .get_ref(3)
        .map_err(|_| damaged())?
        .as_blob()
        .map_err(|_| damaged())?;
    Ok(StoredProfile {
        account: row.get(0).map_err(|_| damaged())?,
        username: row.get(1).map_err(|_| damaged())?,
        uid: row.get(2).map_err(|_| damaged())?,
        settings: serde_json::from_slice(bytes).map_err(|_| damaged())?,
    })
}
