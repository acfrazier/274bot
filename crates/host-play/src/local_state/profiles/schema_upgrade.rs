//! The 0.3.0 storage upgrade: settles pending vault writes, then reassembles
//! the profile rows and their settings.

use std::path::Path;

use super::*;

/// Reassemble only the rows 0.3.0 would join, including a published pending
/// rename or mixed save. No vault is rewritten by the schema migration.
pub(super) fn migrate_v8(tx: &Transaction<'_>, root: &StateRoot) -> Result<(), SqlFailure> {
    let migration = |e| db_error(e, "upgrading 0.3.0 profile storage");
    let pending_resets = settle_v8(tx, root)?;
    tx.execute_batch("ALTER TABLE profile_row RENAME TO profile_row_v8; ALTER TABLE vault_binding RENAME TO vault_binding_v8;")
        .map_err(migration)?;
    tx.execute_batch(SCHEMA).map_err(migration)?;
    tx.execute_batch(
        "INSERT INTO vault_binding (server, component, absent_ok, uid_high)
        SELECT server, component, absent_ok, uid_high FROM vault_binding_v8;
        DELETE FROM profile_setting WHERE row NOT IN (
           SELECT r.id FROM profile_row_v8 r JOIN vault_binding_v8 b USING (server)
           WHERE r.state = 'active' AND r.generation = b.generation
        );",
    )
    .map_err(migration)?;
    for (server, component, digest) in pending_resets {
        insert_binding(tx, &server, &component)?;
        tx.execute(
            "UPDATE vault_binding SET reset_image = ?2 WHERE server = ?1",
            params![server, digest],
        )
        .map_err(migration)?;
    }
    let mut query = tx.prepare("SELECT r.id, r.server, r.account, r.username, r.uid FROM profile_row_v8 r
        JOIN vault_binding_v8 b USING (server) WHERE r.state = 'active' AND r.generation = b.generation")
        .map_err(migration)?;
    let mut rows = query.query([]).map_err(migration)?;
    let mut parts = tx
        .prepare(
            "SELECT part, chunk, body FROM profile_setting WHERE row = ?1 ORDER BY part, chunk",
        )
        .map_err(migration)?;
    while let Some(row) = rows.next().map_err(migration)? {
        migrate_row(tx, row, &mut parts)?;
    }
    drop(rows);
    drop(parts);
    drop(query);
    tx.execute_batch("DROP TABLE profile_setting; DROP TABLE profile_row_v8; DROP TABLE vault_pending; DROP TABLE vault_binding_v8;")
        .map_err(migration)
}

fn migrate_row(
    tx: &Transaction<'_>,
    row: &rusqlite::Row<'_>,
    parts: &mut rusqlite::Statement<'_>,
) -> Result<(), SqlFailure> {
    let migration = |e| db_error(e, "upgrading 0.3.0 profile storage");
    let id: i64 = row.get(0).map_err(migration)?;
    let settings = decode_v8(parts, id)?;
    let bytes = serde_json::to_vec(&settings).map_err(|_| damaged())?;
    if bytes.len() > SETTINGS_MAX {
        return Err(damaged());
    }
    tx.execute("DELETE FROM profile_setting WHERE row = ?1", [id])
        .map_err(migration)?;
    tx.execute(
        "INSERT INTO profile_row VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            row.get::<_, String>(1).map_err(migration)?,
            row.get::<_, String>(2).map_err(migration)?,
            row.get::<_, String>(3).map_err(migration)?,
            row.get::<_, i32>(4).map_err(migration)?,
            bytes,
        ],
    )
    .map_err(migration)?;
    Ok(())
}

fn decode_v8(query: &mut rusqlite::Statement<'_>, id: i64) -> Result<ProfileSettings, SqlFailure> {
    let migration = |e| db_error(e, "reading 0.3.0 profile settings");
    let mut rows = query.query([id]).map_err(migration)?;
    let mut parts: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut previous: Option<(String, i64)> = None;
    while let Some(row) = rows.next().map_err(migration)? {
        let part: String = row.get(0).map_err(migration)?;
        let chunk: i64 = row.get(1).map_err(migration)?;
        let expected = previous
            .as_ref()
            .filter(|(name, _)| name == &part)
            .map_or(0, |(_, index)| index + 1);
        if chunk != expected {
            return Err(damaged());
        }
        let body = row
            .get_ref(2)
            .map_err(migration)?
            .as_blob()
            .map_err(|_| damaged())?;
        parts
            .entry(part.clone())
            .or_default()
            .extend_from_slice(body);
        previous = Some((part, chunk));
    }
    settings_from_parts(parts)
}

fn settings_from_parts(
    mut parts: BTreeMap<String, Vec<u8>>,
) -> Result<ProfileSettings, SqlFailure> {
    let base = parts.remove("").ok_or_else(damaged)?;
    let mut settings: ProfileSettings = serde_json::from_slice(&base).map_err(|_| damaged())?;
    for (name, bytes) in parts {
        let key = name.strip_prefix("bag:").ok_or_else(damaged)?;
        let bag = serde_json::from_slice(&bytes).map_err(|_| damaged())?;
        settings.script_settings.insert(key.to_owned(), bag);
    }
    Ok(settings)
}

/// One vault write the 0.3.0 database left pending, as its row states it.
struct PendingWrite {
    server: String,
    kind: String,
    before: Option<FileDigest>,
    after: Option<FileDigest>,
    old_id: Option<i64>,
    new_id: Option<i64>,
    component: Option<String>,
}

/// What settling the pending writes leaves: resets still awaiting an unlock,
/// and the server whose completed reset cancels its other writes.
#[derive(Default)]
struct PendingSettlement {
    pending_resets: Vec<(String, String, FileDigest)>,
    completed_reset: Option<String>,
}

fn settle_v8(
    tx: &Transaction<'_>,
    root: &StateRoot,
) -> Result<Vec<(String, String, FileDigest)>, SqlFailure> {
    let migration = |e| db_error(e, "settling a 0.3.0 vault write");
    let mut query = tx.prepare("SELECT p.server, p.kind, p.old_digest, p.new_digest, p.old_row, p.new_row,
             coalesce(s.vault, b.component) FROM vault_pending p
             LEFT JOIN vault_binding b USING (server) LEFT JOIN server_profile s ON s.name_key = p.server
             ORDER BY p.server, p.kind = 'reset' DESC").map_err(migration)?;
    let mut rows = query.query([]).map_err(migration)?;
    let mut settlement = PendingSettlement::default();
    while let Some(row) = rows.next().map_err(migration)? {
        let server: String = row.get(0).map_err(migration)?;
        if settlement.completed_reset.as_deref() == Some(server.as_str()) {
            continue;
        }
        let write = PendingWrite::read(row, server)?;
        write.settle(tx, root, &mut settlement)?;
    }
    Ok(settlement.pending_resets)
}

fn migration_error(error: rusqlite::Error) -> SqlFailure {
    db_error(error, "settling a 0.3.0 vault write")
}

impl PendingWrite {
    fn read(row: &rusqlite::Row<'_>, server: String) -> Result<Self, SqlFailure> {
        Ok(Self {
            server,
            kind: row.get(1).map_err(migration_error)?,
            before: row.get(2).map_err(migration_error)?,
            after: row.get(3).map_err(migration_error)?,
            old_id: row.get(4).map_err(migration_error)?,
            new_id: row.get(5).map_err(migration_error)?,
            component: row.get(6).map_err(migration_error)?,
        })
    }

    fn refused(&self) -> SqlFailure {
        SqlFailure::refused(
            FailureReason::Dirty,
            format!(
                "Finish the pending vault write for {} in 274bot 0.3.0 before upgrading.",
                self.server
            ),
        )
    }

    fn settle(
        &self,
        tx: &Transaction<'_>,
        root: &StateRoot,
        settlement: &mut PendingSettlement,
    ) -> Result<(), SqlFailure> {
        let component = self.component.clone().ok_or_else(|| self.refused())?;
        vault::VaultBinding::new(&self.server, &component).map_err(|_| self.refused())?;
        let path = root.path().join(&component);
        let actual = vault::current_digest(&path).map_err(|_| self.refused())?;
        match self.kind.as_str() {
            "reset" => self.settle_reset(tx, &component, &path, actual, settlement),
            "rename" if actual.is_some() && actual == self.after => self.settle_rename(tx, &path),
            "seal" if actual.is_some() && actual == self.after => {
                vault::sync_directory(&path).map_err(|_| self.refused())
            }
            _ if self.kind == "seal" || actual.is_none() || actual != self.before => {
                Err(self.refused())
            }
            _ => Ok(()),
        }
    }

    fn settle_reset(
        &self,
        tx: &Transaction<'_>,
        component: &str,
        path: &Path,
        actual: Option<FileDigest>,
        settlement: &mut PendingSettlement,
    ) -> Result<(), SqlFailure> {
        match (actual, self.before) {
            // Keep the reset pending until an authenticated unlock or reconfirmed reset.
            (Some(actual), Some(before)) if actual == before => {
                settlement
                    .pending_resets
                    .push((self.server.clone(), component.to_owned(), before));
            }
            (None, previous) => {
                if previous.is_some() {
                    vault::sync_directory(path).map_err(|_| self.refused())?;
                }
                tx.execute(
                    "INSERT INTO vault_binding (server, component, origin, generation, absent_ok)
                     VALUES (?1, ?2, 'reset', 1 + max(
                         coalesce((SELECT max(generation) FROM profile_row WHERE server = ?1), 0),
                         coalesce((SELECT generation FROM vault_binding WHERE server = ?1), 0)
                     ), 1)
                     ON CONFLICT(server) DO UPDATE SET generation = excluded.generation, absent_ok = 1",
                    params![self.server, component],
                )
                .map_err(migration_error)?;
                // A completed reset cancels every other pending write for this server.
                settlement.completed_reset = Some(self.server.clone());
            }
            _ => return Err(self.refused()),
        }
        Ok(())
    }

    fn settle_rename(&self, tx: &Transaction<'_>, path: &Path) -> Result<(), SqlFailure> {
        vault::sync_directory(path).map_err(|_| self.refused())?;
        if let (Some(old), Some(new)) = (self.old_id, self.new_id) {
            tx.execute(
                "UPDATE profile_row SET state = 'retired' WHERE id = ?1 AND server = ?2",
                params![old, self.server],
            )
            .map_err(migration_error)?;
            tx.execute(
                "UPDATE profile_row SET state = 'active' WHERE id = ?1 AND server = ?2",
                params![new, self.server],
            )
            .map_err(migration_error)?;
        } else {
            tx.execute("UPDATE profile_row AS old SET state = 'retired' WHERE server = ?1 AND state = 'active'
                AND EXISTS (SELECT 1 FROM profile_row AS new WHERE new.server = old.server AND new.generation = old.generation
                    AND new.account = old.account AND new.state = 'pending')", [&self.server]).map_err(migration_error)?;
            tx.execute("UPDATE profile_row SET state = 'active' WHERE server = ?1 AND state = 'pending' AND generation = (
                SELECT generation FROM vault_binding WHERE server = ?1)", [&self.server]).map_err(migration_error)?;
        }
        Ok(())
    }
}
