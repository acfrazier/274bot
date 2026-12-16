//! Bank hint evidence for live cells and seeding (test builds only).

use super::*;

/// One bank hint as the state database holds it, for live-cell evidence and
/// seeding (test builds only).
#[cfg(any(test, feature = "test-support"))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredBankHint {
    pub observed_at_unix: u64,
    pub rows: Vec<(i32, i32)>,
}

#[cfg(any(test, feature = "test-support"))]
impl super::files::StateRoot {
    /// The most recently saved hint of `account` under `profile`, whatever
    /// content it was observed under, read through a connection of its own.
    /// `Ok(None)` while the database or the hint does not exist.
    pub fn stored_bank_hint(
        &self,
        profile: &str,
        account: &str,
    ) -> Result<Option<StoredBankHint>, String> {
        let Some(conn) = self.test_connection(rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)? else {
            return Ok(None);
        };
        let row = conn
            .query_row(
                "SELECT observed_at, rows FROM bank_hint
                 WHERE profile = ?1 AND account = ?2 ORDER BY version DESC LIMIT 1",
                params![profile, account],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, Vec<u8>>(1)?)),
            )
            .optional()
            .map_err(|error| format!("reading the stored hint: {error}"))?;
        row.map(|(observed_at, raw)| decode_stored_hint(observed_at, &raw))
            .transpose()
    }

    /// Replace the rows of the stored hints of `account` under `profile`
    /// while no service runs on this root, as a live cell seeds a stale
    /// hint between two processes. The version and the time stay.
    pub fn replace_stored_bank_hint_rows(
        &self,
        profile: &str,
        account: &str,
        rows: &[(i32, i32)],
    ) -> Result<(), String> {
        let Some(conn) = self.test_connection(rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)? else {
            return Err("there is no state database to change".to_string());
        };
        let changed = conn
            .execute(
                "UPDATE bank_hint SET rows = ?3 WHERE profile = ?1 AND account = ?2",
                params![profile, account, encode_rows(rows)],
            )
            .map_err(|error| format!("replacing the stored rows: {error}"))?;
        if changed == 0 {
            return Err(format!("no stored bank hint of {profile}/{account}"));
        }
        Ok(())
    }

    /// Delete the stored hints of `account` under `profile` while no service
    /// runs on this root, as the cold live cell starts from no hint.
    pub fn remove_stored_bank_hint(&self, profile: &str, account: &str) -> Result<(), String> {
        let Some(conn) = self.test_connection(rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)? else {
            return Ok(());
        };
        conn.execute(
            "DELETE FROM bank_hint WHERE profile = ?1 AND account = ?2",
            params![profile, account],
        )
        .map_err(|error| format!("removing the stored hint: {error}"))?;
        Ok(())
    }

    fn test_connection(&self, flags: rusqlite::OpenFlags) -> Result<Option<Connection>, String> {
        match std::fs::symlink_metadata(self.database_file()) {
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(format!("the state database: {error}")),
        }
        let conn = Connection::open_with_flags(self.database_file(), flags)
            .map_err(|error| format!("opening the state database: {error}"))?;
        conn.busy_timeout(std::time::Duration::from_secs(5))
            .map_err(|error| format!("the state database: {error}"))?;
        Ok(Some(conn))
    }
}

#[cfg(any(test, feature = "test-support"))]
fn decode_stored_hint(observed_at: i64, raw: &[u8]) -> Result<StoredBankHint, String> {
    Ok(StoredBankHint {
        observed_at_unix: u64::try_from(observed_at)
            .map_err(|_| "a negative observation time".to_string())?,
        rows: decode_rows(raw).ok_or_else(|| "rows that are not whole".to_string())?,
    })
}
