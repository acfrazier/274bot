use std::collections::HashSet;
use std::sync::Arc;

use api::hostlog::Level;
use api::local_state::{FailureReason, StoreVersion};
use rusqlite::{params, Connection};

use super::super::files;
use super::super::sql::{self, Db, SqlFailure, WaitCause};
use super::db_error;
use super::edit::write_roster;
use super::roster::DOMAIN;
use super::roster::{ServerRoster, ServerRosterError};
use super::rows::{binding_component_of, binding_owner_of, read_roster, read_version};
use crate::servers::{LaunchProfile, LaunchTransport, LaunchWorld, Servers};

impl Db {
    pub(super) fn read_servers(
        &mut self,
        clock: Option<StoreVersion>,
        notices: &mut Vec<(Level, String)>,
    ) -> Result<Result<ServerRoster, ServerRosterError>, SqlFailure> {
        self.open_for_domain()?;
        let mut result = self.read_servers_open(clock, notices);
        self.after_failure(&mut result);
        result
    }

    fn read_servers_open(
        &mut self,
        clock: Option<StoreVersion>,
        notices: &mut Vec<(Level, String)>,
    ) -> Result<Result<ServerRoster, ServerRosterError>, SqlFailure> {
        let conn = self.conn.as_mut().ok_or_else(sql::closed)?;
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Deferred)
            .map_err(|error| db_error(error, "reading the server roster"))?;
        let version = read_version(&tx)?;
        if let Some(version) = version {
            let snapshot = read_roster(&tx, version)?;
            let unseen = unseen_shipped_presets(&tx)?;
            tx.commit()
                .map_err(|error| db_error(error, "ending the server roster read"))?;
            if unseen.is_empty() {
                return Ok(Ok(snapshot));
            }
            let guard = self.guard()?;
            return self
                .introduce_unseen_presets_under_guard(&guard, clock, notices)
                .map(Ok);
        }
        drop(tx);
        self.seed_builtins(clock)
    }

    /// Seed the built-in server roster and shipped presets into an empty
    /// database: this is the first read of a fresh root, so the writer creates
    /// the roster, its head version, and the seen-preset ledger in one write
    /// transaction.
    fn seed_builtins(
        &mut self,
        clock: Option<StoreVersion>,
    ) -> Result<Result<ServerRoster, ServerRosterError>, SqlFailure> {
        let guard = self.guard()?;
        let conn = self.conn.as_mut().ok_or_else(sql::closed)?;
        let tx = sql::begin_write(conn, &self.root, &guard, "seeding server presets")?;
        if read_version(&tx)?.is_some() {
            return Err(SqlFailure::Wait(WaitCause::Busy));
        }
        let servers = Servers::builtins();
        let version = sql::next_version(&tx, clock)?;
        let Some(mut budget) = self::write_roster(&tx, &servers)? else {
            return Err(SqlFailure::refused(
                FailureReason::Io,
                "The shipped server roster exceeds the SQLite capacity",
            ));
        };
        write_roster_head(&tx, version)?;
        record_shipped_presets(&tx)?;
        if !budget.admits()? {
            return Err(SqlFailure::refused(
                FailureReason::Io,
                "The shipped server roster exceeds the SQLite capacity",
            ));
        }
        drop(budget);
        tx.commit()
            .map_err(|error| db_error(error, "committing the server presets"))?;
        Ok(Ok(ServerRoster {
            version,
            servers: Arc::new(servers),
        }))
    }

    /// Best-effort introduction of unseen shipped presets in its own write
    /// transaction while the caller holds `guard`. If SQLite reports
    /// `SQLITE_FULL` (which automatically rolls back the outer transaction and
    /// closes all savepoints), returns the existing durable `current` snapshot
    /// cleanly instead of refusing startup.
    fn introduce_unseen_presets_under_guard(
        &mut self,
        guard: &files::WriteLock,
        clock: Option<StoreVersion>,
        notices: &mut Vec<(Level, String)>,
    ) -> Result<ServerRoster, SqlFailure> {
        let conn = self.conn.as_mut().ok_or_else(sql::closed)?;
        let tx = sql::begin_write(
            conn,
            &self.root,
            guard,
            "introducing shipped server presets",
        )?;
        let Some(current_version) = read_version(&tx)? else {
            return Err(SqlFailure::Wait(WaitCause::Busy));
        };
        let current = read_roster(&tx, current_version)?;
        let unseen = unseen_shipped_presets(&tx)?;
        if unseen.is_empty() {
            tx.commit()
                .map_err(|error| db_error(error, "ending the shipped-preset check"))?;
            return Ok(current);
        }
        let mut candidate = current.servers().clone();
        let mut budget = ImportBudget::new(&tx)?;
        let summary = match introduce_unseen_presets(&tx, &mut candidate, &unseen, &mut budget)? {
            PresetIntroOutcome::Completed(summary) => summary,
            PresetIntroOutcome::DatabaseFull => {
                drop(budget);
                return Ok(keep_roster_on_database_full(tx, notices, current));
            }
        };
        let final_version =
            match bump_roster_version(&tx, &candidate, &summary, clock, current_version)? {
                VersionBump::Bumped(version) => version,
                VersionBump::DatabaseFull => {
                    drop(budget);
                    return Ok(keep_roster_on_database_full(tx, notices, current));
                }
            };
        drop(budget);
        if !commit_introduction(tx, notices, &current)? {
            return Ok(current);
        }
        push_preset_intro_notice(
            notices,
            &summary,
            &candidate,
            current_version,
            final_version,
        );
        Ok(ServerRoster {
            version: final_version,
            servers: Arc::new(candidate),
        })
    }
}

/// Commit the introduction transaction. Returns `true` when it committed, or
/// `false` when SQLite reported SQLITE_FULL and the caller should keep the
/// current roster (the skip notice is already pushed).
fn commit_introduction(
    tx: rusqlite::Transaction<'_>,
    notices: &mut Vec<(Level, String)>,
    current: &ServerRoster,
) -> Result<bool, SqlFailure> {
    match tx.commit() {
        Ok(()) => Ok(true),
        Err(error) if is_sqlite_full(&error) => {
            push_database_full_notice(notices, current);
            Ok(false)
        }
        Err(error) => Err(db_error(error, "committing shipped server presets")),
    }
}

/// SQLite reported SQLITE_FULL mid-introduction and has already rolled the
/// transaction back. Keep the existing durable roster and note the skip.
fn keep_roster_on_database_full(
    tx: rusqlite::Transaction<'_>,
    notices: &mut Vec<(Level, String)>,
    current: ServerRoster,
) -> ServerRoster {
    drop(tx);
    push_database_full_notice(notices, &current);
    current
}

/// Note that a preset-intro was skipped because the database is full and the
/// existing roster version was kept.
fn push_database_full_notice(notices: &mut Vec<(Level, String)>, current: &ServerRoster) {
    notices.push((
        Level::Info,
        format!(
            "local state: servers preset-intro skipped: database is full; \
             keeping existing roster version={}",
            current.version().get()
        ),
    ));
}

/// Outcome of advancing the roster head after introducing presets.
enum VersionBump {
    Bumped(StoreVersion),
    DatabaseFull,
}

/// Validate the candidate roster and advance the head to a new version, or
/// keep the current version when nothing was added. `DatabaseFull` means
/// SQLite reported SQLITE_FULL and the caller must keep the existing roster.
fn bump_roster_version(
    tx: &rusqlite::Transaction<'_>,
    candidate: &Servers,
    summary: &PresetIntroSummary,
    clock: Option<StoreVersion>,
    current_version: StoreVersion,
) -> Result<VersionBump, SqlFailure> {
    if summary.added.is_empty() {
        return Ok(VersionBump::Bumped(current_version));
    }
    candidate
        .validate()
        .map_err(|error| SqlFailure::refused(FailureReason::Schema, error))?;
    let next_version = sql::next_version(tx, clock)?;
    if let Err(error) = tx.execute(
        "UPDATE domain_head SET version = ?2 WHERE domain = ?1",
        params![DOMAIN, sql::be(next_version.get())],
    ) {
        if is_sqlite_full(&error) {
            return Ok(VersionBump::DatabaseFull);
        }
        return Err(db_error(error, "updating the server roster head"));
    }
    if let Err(error) = tx.execute(
        "UPDATE store_meta SET sequence = ?1 WHERE id = 1",
        [sql::be(next_version.get())],
    ) {
        if is_sqlite_full(&error) {
            return Ok(VersionBump::DatabaseFull);
        }
        return Err(db_error(error, "advancing the server roster version"));
    }
    Ok(VersionBump::Bumped(next_version))
}
/// Write the roster's head version and advance the store's global sequence,
/// the two metadata rows every roster write must keep in step.
fn write_roster_head(
    tx: &rusqlite::Transaction<'_>,
    version: StoreVersion,
) -> Result<(), SqlFailure> {
    tx.execute(
        "INSERT INTO domain_head (domain, version) VALUES (?1, ?2)",
        params![DOMAIN, sql::be(version.get())],
    )
    .map_err(|error| db_error(error, "writing the server roster head"))?;
    tx.execute(
        "UPDATE store_meta SET sequence = ?1 WHERE id = 1",
        [sql::be(version.get())],
    )
    .map_err(|error| db_error(error, "advancing the server roster version"))?;
    Ok(())
}

/// Record every shipped preset as seen, so a later read does not reintroduce
/// them.
fn record_shipped_presets(tx: &rusqlite::Transaction<'_>) -> Result<(), SqlFailure> {
    for preset in Servers::shipped_presets() {
        record_seen_preset(tx, &preset.name.to_ascii_lowercase(), "seeded")
            .map_err(|error| db_error(error, "recording a seeded shipped preset"))?;
    }
    Ok(())
}

struct PresetIntroSummary {
    added: Vec<String>,
    skipped_collision: Vec<String>,
    skipped_capacity: Vec<String>,
}

fn push_preset_intro_notice(
    notices: &mut Vec<(Level, String)>,
    summary: &PresetIntroSummary,
    candidate: &Servers,
    old_version: StoreVersion,
    new_version: StoreVersion,
) {
    if summary.added.is_empty()
        && summary.skipped_collision.is_empty()
        && summary.skipped_capacity.is_empty()
    {
        return;
    }
    let profiles = candidate.servers.len();
    let old_num = old_version.get();
    let new_num = new_version.get();
    notices.push((
        Level::Info,
        format!(
            "local state: servers preset-intro added=[{}] skipped_collision=[{}] \
             skipped_capacity=[{}] profiles={profiles} old={old_num} new={new_num}",
            summary.added.join(","),
            summary.skipped_collision.join(","),
            summary.skipped_capacity.join(","),
        ),
    ));
}

fn is_sqlite_full(error: &rusqlite::Error) -> bool {
    error.sqlite_error_code() == Some(rusqlite::ErrorCode::DiskFull)
}

fn read_seen_presets(conn: &Connection) -> Result<HashSet<String>, SqlFailure> {
    let mut statement = conn
        .prepare("SELECT key FROM seen_preset")
        .map_err(|error| db_error(error, "preparing the shipped-preset ledger read"))?;
    let rows = statement
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(|error| db_error(error, "reading the shipped-preset ledger"))?;
    let mut seen = HashSet::new();
    for row in rows {
        seen.insert(
            row.map_err(|error| db_error(error, "decoding a shipped-preset ledger row"))?
                .to_ascii_lowercase(),
        );
    }
    Ok(seen)
}

fn unseen_shipped_presets(conn: &Connection) -> Result<Vec<LaunchProfile>, SqlFailure> {
    let seen = read_seen_presets(conn)?;
    Ok(Servers::shipped_presets()
        .into_iter()
        .filter(|preset| !seen.contains(&preset.name.to_ascii_lowercase()))
        .collect())
}

fn record_seen_preset(
    conn: &Connection,
    preset_key: &str,
    _kind: &str,
) -> Result<(), rusqlite::Error> {
    conn.execute(
        "INSERT OR IGNORE INTO seen_preset (key) VALUES (?1)",
        [preset_key],
    )?;
    Ok(())
}

pub(super) fn record_seen_presets_for_edit(
    conn: &Connection,
    added: Option<&LaunchProfile>,
    edited_old: Option<&LaunchProfile>,
    edited_new: Option<&LaunchProfile>,
    removed: Option<&LaunchProfile>,
) -> Result<(), SqlFailure> {
    for (profile, kind) in [
        (added, "added"),
        (edited_old, "present"),
        (edited_new, "present"),
        (removed, "removed"),
    ] {
        if let Some(preset) = profile.and_then(|p| Servers::shipped_preset(&p.name)) {
            record_seen_preset(conn, &preset.name.to_ascii_lowercase(), kind)
                .map_err(|error| db_error(error, "recording a shipped-preset edit"))?;
        }
    }
    Ok(())
}

enum PresetDisposition {
    Present,
    Collision,
    Eligible,
}

fn preset_disposition(
    conn: &Connection,
    servers: &Servers,
    preset: &LaunchProfile,
) -> Result<PresetDisposition, SqlFailure> {
    if servers
        .servers
        .iter()
        .any(|existing| existing.name.eq_ignore_ascii_case(&preset.name))
    {
        return Ok(PresetDisposition::Present);
    }
    if servers
        .servers
        .iter()
        .any(|existing| existing.vault.eq_ignore_ascii_case(&preset.vault))
    {
        return Ok(PresetDisposition::Collision);
    }
    let key = preset.name.to_ascii_lowercase();
    let vault_key = preset.vault.to_ascii_lowercase();
    if binding_component_of(conn, &key)?.is_some_and(|bound| bound != vault_key) {
        return Ok(PresetDisposition::Collision);
    }
    if binding_owner_of(conn, &vault_key)?.is_some_and(|owner| owner != key) {
        return Ok(PresetDisposition::Collision);
    }
    Ok(PresetDisposition::Eligible)
}

enum PresetWriteOutcome {
    Applied,
    BudgetExceeded,
    DatabaseFull,
}

enum PresetIntroOutcome {
    Completed(PresetIntroSummary),
    DatabaseFull,
}

fn rollback_savepoint(conn: &Connection, name: &str, what: &str) -> Result<(), SqlFailure> {
    if conn.is_autocommit() {
        return Ok(());
    }
    conn.execute_batch(&format!(
        "ROLLBACK TO SAVEPOINT {name}; RELEASE SAVEPOINT {name}"
    ))
    .map_err(|error| db_error(error, what))
}

fn try_record_seen_preset(
    conn: &Connection,
    preset_key: &str,
    kind: &str,
    budget: &mut ImportBudget<'_>,
) -> Result<PresetWriteOutcome, SqlFailure> {
    if conn.is_autocommit() {
        return Ok(PresetWriteOutcome::DatabaseFull);
    }
    conn.execute_batch("SAVEPOINT server_preset_seen")
        .map_err(|error| db_error(error, "starting shipped-preset ledger savepoint"))?;
    match record_seen_preset(conn, preset_key, kind) {
        Ok(()) => {}
        Err(error) if is_sqlite_full(&error) => return Ok(PresetWriteOutcome::DatabaseFull),
        Err(error) => {
            let _ = rollback_savepoint(
                conn,
                "server_preset_seen",
                "rolling back shipped-preset ledger savepoint",
            );
            return Err(db_error(error, "recording a shipped-preset ledger row"));
        }
    }
    if !budget.admits()? {
        rollback_savepoint(
            conn,
            "server_preset_seen",
            "rolling back shipped-preset ledger savepoint",
        )?;
        return Ok(PresetWriteOutcome::BudgetExceeded);
    }
    match conn.execute_batch("RELEASE SAVEPOINT server_preset_seen") {
        Ok(()) => Ok(PresetWriteOutcome::Applied),
        Err(error) if is_sqlite_full(&error) => Ok(PresetWriteOutcome::DatabaseFull),
        Err(error) => Err(db_error(error, "releasing shipped-preset ledger savepoint")),
    }
}

fn try_insert_single_profile(
    conn: &Connection,
    position: usize,
    item: &LaunchProfile,
    budget: &mut ImportBudget<'_>,
) -> Result<PresetWriteOutcome, SqlFailure> {
    let key = item.name.to_ascii_lowercase();
    let login = serde_json::to_vec(&item.login_key)
        .map_err(|error| SqlFailure::refused(FailureReason::Schema, error.to_string()))?;
    if key
        .len()
        .saturating_add(item.name.len())
        .saturating_add(login.len())
        .saturating_add(item.vault.len())
        > sql::DOCUMENT_MAX as usize
    {
        return Ok(PresetWriteOutcome::BudgetExceeded);
    }
    match conn.execute(
        "INSERT INTO server_profile
        (name_key, display_name, position, revision, transport, login_key, vault, members, plaintext)
        VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            key,
            item.name,
            position as i64,
            item.revision,
            match item.transport {
                LaunchTransport::Tcp => "tcp",
                LaunchTransport::Wss => "wss",
            },
            login,
            item.vault,
            item.members,
            item.allow_plaintext_offhost
        ],
    ) {
        Ok(_) => {}
        Err(error) if is_sqlite_full(&error) => return Ok(PresetWriteOutcome::DatabaseFull),
        Err(error) => return Err(db_error(error, "introducing a shipped server profile")),
    }
    if !budget.admits()? {
        return Ok(PresetWriteOutcome::BudgetExceeded);
    }
    for (world_pos, world) in item.worlds.iter().enumerate() {
        match insert_world(conn, &key, world_pos, world, budget)? {
            PresetWriteOutcome::Applied => {}
            outcome => return Ok(outcome),
        }
    }
    Ok(PresetWriteOutcome::Applied)
}

/// Insert one world row for a profile, enforcing the document size limit and
/// the import budget. Returns `Applied` when the world was inserted and the
/// budget still admits more work.
fn insert_world(
    conn: &Connection,
    key: &str,
    world_pos: usize,
    world: &LaunchWorld,
    budget: &mut ImportBudget<'_>,
) -> Result<PresetWriteOutcome, SqlFailure> {
    if key
        .len()
        .saturating_add(world.host.len())
        .saturating_add(world.asset_host.len())
        > sql::DOCUMENT_MAX as usize
    {
        return Ok(PresetWriteOutcome::BudgetExceeded);
    }
    match conn.execute(
        "INSERT INTO server_world
        (profile, position, number, host, port, node_id, asset_host, asset_port)
        VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            key,
            world_pos as i64,
            world.number,
            world.host,
            world.port,
            world.node_id,
            world.asset_host,
            world.asset_port
        ],
    ) {
        Ok(_) => {}
        Err(error) if is_sqlite_full(&error) => return Ok(PresetWriteOutcome::DatabaseFull),
        Err(error) => return Err(db_error(error, "introducing a shipped server world")),
    }
    if !budget.admits()? {
        return Ok(PresetWriteOutcome::BudgetExceeded);
    }
    Ok(PresetWriteOutcome::Applied)
}

/// Step-level progress of one preset while introducing unseen presets.
/// `Recorded` means the preset was fully handled (or safely skipped) and the
/// loop continues; `DatabaseFull` means SQLite reported SQLITE_FULL and the
/// caller must halt the whole introduction.
enum PresetStep {
    Recorded,
    DatabaseFull,
}

fn introduce_unseen_presets(
    conn: &Connection,
    servers: &mut Servers,
    unseen: &[LaunchProfile],
    budget: &mut ImportBudget<'_>,
) -> Result<PresetIntroOutcome, SqlFailure> {
    let mut summary = PresetIntroSummary {
        added: Vec::new(),
        skipped_collision: Vec::new(),
        skipped_capacity: Vec::new(),
    };
    for preset in unseen {
        let key = preset.name.to_ascii_lowercase();
        let step = match preset_disposition(conn, servers, preset)? {
            PresetDisposition::Present => {
                record_seen_ledger_or_full(conn, &key, "present", budget)?
            }
            PresetDisposition::Collision => {
                let step = record_seen_ledger_or_full(conn, &key, "skipped-collision", budget)?;
                if matches!(step, PresetStep::DatabaseFull) {
                    step
                } else {
                    summary.skipped_collision.push(preset.name.clone());
                    PresetStep::Recorded
                }
            }
            PresetDisposition::Eligible => {
                introduce_eligible_preset(conn, servers, preset, &mut summary, &key, budget)?
            }
        };
        if matches!(step, PresetStep::DatabaseFull) {
            return Ok(PresetIntroOutcome::DatabaseFull);
        }
    }
    Ok(PresetIntroOutcome::Completed(summary))
}

/// Record a preset in the seen ledger through `try_record_seen_preset`,
/// mapping the ledger write's SQLITE_FULL outcome to the introduction step's
/// `DatabaseFull` halt.
fn record_seen_ledger_or_full(
    conn: &Connection,
    preset_key: &str,
    kind: &str,
    budget: &mut ImportBudget<'_>,
) -> Result<PresetStep, SqlFailure> {
    if matches!(
        try_record_seen_preset(conn, preset_key, kind, budget)?,
        PresetWriteOutcome::DatabaseFull
    ) {
        return Ok(PresetStep::DatabaseFull);
    }
    Ok(PresetStep::Recorded)
}

/// Introduce one eligible preset inside the `server_preset_add` savepoint:
/// insert the profile row, record it in the seen ledger, then release the
/// savepoint and adopt the preset, or roll back and note the skip, according
/// to the budget outcome.
fn introduce_eligible_preset(
    conn: &Connection,
    servers: &mut Servers,
    preset: &LaunchProfile,
    summary: &mut PresetIntroSummary,
    key: &str,
    budget: &mut ImportBudget<'_>,
) -> Result<PresetStep, SqlFailure> {
    if conn.is_autocommit() {
        return Ok(PresetStep::DatabaseFull);
    }
    let position = servers.servers.len();
    conn.execute_batch("SAVEPOINT server_preset_add")
        .map_err(|error| db_error(error, "starting shipped-preset savepoint"))?;
    let outcome = record_introduction(conn, position, preset, key, budget)?;
    match outcome {
        PresetWriteOutcome::Applied => release_introduction(conn, servers, summary, preset),
        PresetWriteOutcome::BudgetExceeded => {
            rollback_savepoint(
                conn,
                "server_preset_add",
                "rolling back shipped-preset savepoint",
            )?;
            let step = record_seen_ledger_or_full(conn, key, "skipped-capacity", budget)?;
            if matches!(step, PresetStep::DatabaseFull) {
                return Ok(step);
            }
            summary.skipped_capacity.push(preset.name.clone());
            Ok(PresetStep::Recorded)
        }
        PresetWriteOutcome::DatabaseFull => {
            // SQLite already rolled back the outer transaction and closed all
            // savepoints on SQLITE_FULL; never execute ROLLBACK TO SAVEPOINT here.
            Ok(PresetStep::DatabaseFull)
        }
    }
}

/// Insert one eligible preset's profile row, then record it in the seen
/// ledger as `introduced` when the insert applied. A ledger write error gets
/// a best-effort rollback of the `server_preset_add` savepoint before the
/// error propagates.
fn record_introduction(
    conn: &Connection,
    position: usize,
    preset: &LaunchProfile,
    key: &str,
    budget: &mut ImportBudget<'_>,
) -> Result<PresetWriteOutcome, SqlFailure> {
    let outcome = try_insert_single_profile(conn, position, preset, budget)?;
    if !matches!(outcome, PresetWriteOutcome::Applied) {
        return Ok(outcome);
    }
    match record_seen_preset(conn, key, "introduced") {
        Ok(()) if budget.admits()? => Ok(PresetWriteOutcome::Applied),
        Ok(()) => Ok(PresetWriteOutcome::BudgetExceeded),
        Err(error) if is_sqlite_full(&error) => Ok(PresetWriteOutcome::DatabaseFull),
        Err(error) => {
            let _ = rollback_savepoint(
                conn,
                "server_preset_add",
                "rolling back shipped-preset savepoint",
            );
            Err(db_error(error, "recording an introduced shipped preset"))
        }
    }
}

/// Release the `server_preset_add` savepoint after a fully recorded
/// introduction and adopt the preset into the roster and summary.
fn release_introduction(
    conn: &Connection,
    servers: &mut Servers,
    summary: &mut PresetIntroSummary,
    preset: &LaunchProfile,
) -> Result<PresetStep, SqlFailure> {
    match conn.execute_batch("RELEASE SAVEPOINT server_preset_add") {
        Ok(()) => {
            servers.servers.push(preset.clone());
            summary.added.push(preset.name.clone());
            Ok(PresetStep::Recorded)
        }
        Err(error) if is_sqlite_full(&error) => Ok(PresetStep::DatabaseFull),
        Err(error) => Err(db_error(error, "releasing shipped-preset savepoint")),
    }
}

pub(super) struct ImportBudget<'conn> {
    occupied_before: u64,
    fixed: u64,
    pages: rusqlite::Statement<'conn>,
    free: Option<rusqlite::Statement<'conn>>,
}

impl<'conn> ImportBudget<'conn> {
    pub(super) fn new(conn: &'conn Connection) -> Result<Self, SqlFailure> {
        // Existing roots and shared metadata can be dirtied without allocating pages.
        let fixed: u64 = conn
            .query_row(
                "SELECT count(*) FROM dbstat WHERE name IN (
                SELECT name FROM sqlite_schema WHERE tbl_name IN
                ('server_profile','server_world','domain_head','seen_preset','store_meta'))",
                [],
                |row| row.get::<_, u32>(0).map(u64::from),
            )
            .map_err(|error| db_error(error, "reserving the server import pages"))?;
        let (occupied_before, free_before) = Self::occupied(conn)?;
        // A freelist trunk contains page_size/4 - 2 entries. Page 1 also changes.
        let freelist_trunks = sql::DB_MAX_PAGES.div_ceil(sql::PAGE_SIZE / 4 - 2);
        Ok(Self {
            occupied_before,
            fixed: fixed + freelist_trunks + 1,
            pages: conn
                .prepare("PRAGMA page_count")
                .map_err(|error| db_error(error, "preparing the server page counter"))?,
            free: if free_before == 0 {
                None
            } else {
                Some(
                    conn.prepare("PRAGMA freelist_count").map_err(|error| {
                        db_error(error, "preparing the server free-page counter")
                    })?,
                )
            },
        })
    }

    pub(super) fn occupied(conn: &Connection) -> Result<(u64, u64), SqlFailure> {
        let pages: u64 = conn
            .query_row("PRAGMA page_count", [], |row| {
                row.get::<_, u32>(0).map(u64::from)
            })
            .map_err(|error| db_error(error, "counting server import pages"))?;
        let free: u64 = conn
            .query_row("PRAGMA freelist_count", [], |row| {
                row.get::<_, u32>(0).map(u64::from)
            })
            .map_err(|error| db_error(error, "counting free server import pages"))?;
        Ok((pages.saturating_sub(free), free))
    }

    pub(super) fn admits(&mut self) -> Result<bool, SqlFailure> {
        let pages: u64 = self
            .pages
            .query_row([], |row| row.get::<_, u32>(0).map(u64::from))
            .map_err(|error| db_error(error, "counting server import pages"))?;
        let free: u64 = if let Some(statement) = self.free.as_mut() {
            statement
                .query_row([], |row| row.get::<_, u32>(0).map(u64::from))
                .map_err(|error| db_error(error, "counting free server import pages"))?
        } else {
            0
        };
        // Inserts need no further freelist queries once it is empty. If SQLite
        // releases a page later, page_count alone is a conservative upper bound.
        if free == 0 {
            self.free = None;
        }
        Ok(pages
            .saturating_sub(free)
            .saturating_sub(self.occupied_before)
            + self.fixed
            <= sql::MAX_PAGES)
    }
}
