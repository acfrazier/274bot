use std::sync::Arc;

use api::local_state::{FailureReason, StoreVersion};
use rusqlite::{params, Connection};

use super::super::sql::{self, Db, SqlFailure};
use super::super::{binding_mismatch, component_taken};
use super::db_error;
use super::import::{record_seen_presets_for_edit, ImportBudget};
use super::roster::{
    ServerMutationOutcome, ServerRoster, ServerRosterEdit, ServerRosterMutationError, DOMAIN,
};
use super::rows::{binding_component_of, binding_owner_of, read_roster, read_version};
use crate::servers::{LaunchProfile, LaunchTransport, Servers};

impl Db {
    pub(super) fn mutate_servers(
        &mut self,
        expected: StoreVersion,
        edit: &ServerRosterEdit,
        clock: Option<StoreVersion>,
    ) -> Result<ServerMutationOutcome, SqlFailure> {
        self.open_for_domain()?;
        let mut result = self.mutate_servers_open(expected, edit, clock);
        self.after_failure(&mut result);
        result
    }

    fn mutate_servers_open(
        &mut self,
        expected: StoreVersion,
        edit: &ServerRosterEdit,
        clock: Option<StoreVersion>,
    ) -> Result<ServerMutationOutcome, SqlFailure> {
        self.ensure_root_use()?;
        let guard = self.guard()?;
        let conn = self.conn.as_mut().ok_or_else(sql::closed)?;
        let tx = sql::begin_write(conn, &self.root, &guard, "editing the server roster")?;
        let Some(current_version) = read_version(&tx)? else {
            return roster_refused(ServerRosterMutationError::Unavailable(
                "Server profiles have not been initialized yet".into(),
            ));
        };
        let current_roster = read_roster(&tx, current_version)?;
        if current_version != expected {
            return Ok(Err((
                ServerRosterMutationError::Conflict {
                    expected,
                    found: current_version,
                },
                Some(current_roster),
            )));
        }
        let mut candidate = current_roster.servers().clone();
        let profiles = match apply_roster_edit(&mut candidate, edit) {
            Ok(profiles) => profiles,
            Err(error) => return roster_refused(error),
        };
        if let Err(error) = validate_candidate_edit(&tx, &candidate, edit, &profiles)? {
            return roster_refused(error);
        }
        let next_version = sql::next_version(&tx, clock)?;
        match commit_roster_edit(tx, &candidate, next_version, edit, &profiles)? {
            Ok(()) => {}
            Err(error) => return roster_refused(error),
        }
        drop(guard);
        Ok(Ok((
            current_version,
            ServerRoster {
                version: next_version,
                servers: Arc::new(candidate),
            },
        )))
    }
}

struct RosterEditProfiles {
    added: Option<LaunchProfile>,
    edited_old: Option<LaunchProfile>,
    removed: Option<LaunchProfile>,
}

fn apply_roster_edit(
    candidate: &mut Servers,
    edit: &ServerRosterEdit,
) -> Result<RosterEditProfiles, ServerRosterMutationError> {
    match edit {
        ServerRosterEdit::Add(profile) => {
            candidate.servers.push(profile.clone());
            Ok(RosterEditProfiles {
                added: Some(profile.clone()),
                edited_old: None,
                removed: None,
            })
        }
        ServerRosterEdit::AddPreset(name) => {
            let Some(preset) = Servers::shipped_preset(name) else {
                return Err(ServerRosterMutationError::NotFound(format!(
                    "Unknown shipped server preset {name:?}"
                )));
            };
            candidate.servers.push(preset.clone());
            Ok(RosterEditProfiles {
                added: Some(preset),
                edited_old: None,
                removed: None,
            })
        }
        ServerRosterEdit::Edit { target, profile } => {
            let Some(index) = find_profile_index(&candidate.servers, target) else {
                return Err(ServerRosterMutationError::NotFound(
                    Servers::unknown_profile_error(target),
                ));
            };
            let edited_old = candidate.servers[index].clone();
            candidate.servers[index] = profile.clone();
            Ok(RosterEditProfiles {
                added: None,
                edited_old: Some(edited_old),
                removed: None,
            })
        }
        ServerRosterEdit::Remove { target } => {
            let Some(index) = find_profile_index(&candidate.servers, target) else {
                return Err(ServerRosterMutationError::NotFound(
                    Servers::unknown_profile_error(target),
                ));
            };
            Ok(RosterEditProfiles {
                added: None,
                edited_old: None,
                removed: Some(candidate.servers.remove(index)),
            })
        }
    }
}

fn roster_refused(error: ServerRosterMutationError) -> Result<ServerMutationOutcome, SqlFailure> {
    Ok(Err((error, None)))
}

fn find_profile_index(servers: &[LaunchProfile], target: &str) -> Option<usize> {
    servers
        .iter()
        .position(|existing| existing.name.eq_ignore_ascii_case(target))
}

fn validate_candidate_edit(
    tx: &rusqlite::Transaction<'_>,
    candidate: &Servers,
    edit: &ServerRosterEdit,
    profiles: &RosterEditProfiles,
) -> Result<Result<(), ServerRosterMutationError>, SqlFailure> {
    if let Err(error) = candidate.validate() {
        return Ok(Err(ServerRosterMutationError::Validation(error)));
    }
    match enforce_s8_bindings(
        tx,
        edit,
        profiles.edited_old.as_ref(),
        profiles.added.as_ref(),
    )? {
        Ok(()) => Ok(Ok(())),
        Err(error) => Ok(Err(ServerRosterMutationError::Binding(error))),
    }
}

fn commit_roster_edit(
    tx: rusqlite::Transaction<'_>,
    candidate: &Servers,
    next_version: StoreVersion,
    edit: &ServerRosterEdit,
    profiles: &RosterEditProfiles,
) -> Result<Result<(), ServerRosterMutationError>, SqlFailure> {
    let mut budget = ImportBudget::new(&tx)?;
    checked(
        tx.execute("DELETE FROM server_world", []),
        "clearing server worlds for roster edit",
    )?;
    checked(
        tx.execute("DELETE FROM server_profile", []),
        "clearing server profiles for roster edit",
    )?;
    if !write_roster_rows(&tx, candidate, &mut budget)? {
        return capacity_refused(
            "The complete roster exceeds the existing SQLite row-length limit or 4 MiB \
             transaction page reservation",
        );
    }
    checked(
        tx.execute(
            "UPDATE domain_head SET version = ?2 WHERE domain = ?1",
            params![DOMAIN, sql::be(next_version.get())],
        ),
        "updating the server roster head",
    )?;
    checked(
        tx.execute(
            "UPDATE store_meta SET sequence = ?1 WHERE id = 1",
            [sql::be(next_version.get())],
        ),
        "advancing the server roster version",
    )?;
    record_seen_presets_for_edit(
        &tx,
        profiles.added.as_ref(),
        profiles.edited_old.as_ref(),
        match edit {
            ServerRosterEdit::Edit { profile, .. } => Some(profile),
            _ => None,
        },
        profiles.removed.as_ref(),
    )?;
    if !budget.admits()? {
        return capacity_refused(
            "The server roster edit exceeds the existing transaction page reservation",
        );
    }
    drop(budget);
    checked(tx.commit(), "committing the server roster edit")?;
    Ok(Ok(()))
}

fn checked<T>(result: Result<T, rusqlite::Error>, what: &str) -> Result<(), SqlFailure> {
    result.map(|_| ()).map_err(|error| db_error(error, what))
}

fn capacity_refused(message: &str) -> Result<Result<(), ServerRosterMutationError>, SqlFailure> {
    Ok(Err(ServerRosterMutationError::Capacity(message.into())))
}

const PERMANENT_REMEDY: &str =
    "Vault bindings are permanent; add a new server name and a new vault component instead.";

fn enforce_s8_bindings(
    conn: &Connection,
    edit: &ServerRosterEdit,
    edited_old: Option<&LaunchProfile>,
    added_profile: Option<&LaunchProfile>,
) -> Result<Result<(), String>, SqlFailure> {
    match edit {
        ServerRosterEdit::Remove { .. } => Ok(Ok(())),
        ServerRosterEdit::Add(_) | ServerRosterEdit::AddPreset(_) => {
            enforce_add_bindings(conn, added_profile.expect("added profile resolved"))
        }
        ServerRosterEdit::Edit { profile, .. } => {
            enforce_edit_bindings(conn, edited_old.expect("edited profile resolved"), profile)
        }
    }
}

fn enforce_add_bindings(
    conn: &Connection,
    profile: &LaunchProfile,
) -> Result<Result<(), String>, SqlFailure> {
    let key = profile.name.to_ascii_lowercase();
    let component = profile.vault.to_ascii_lowercase();
    if let Some(bound) = binding_component_of(conn, &key)? {
        if bound != component {
            return Ok(Err(format!(
                "{} Re-adding {} requires vault component {bound:?}. {PERMANENT_REMEDY}",
                binding_mismatch(&profile.name, &component, &bound),
                profile.name
            )));
        }
    }
    if let Some(owner) = binding_owner_of(conn, &component)? {
        if owner != key {
            return Ok(Err(format!(
                "{} {PERMANENT_REMEDY}",
                component_taken(&profile.name, &component, &owner)
            )));
        }
    }
    Ok(Ok(()))
}

fn enforce_edit_bindings(
    conn: &Connection,
    old: &LaunchProfile,
    profile: &LaunchProfile,
) -> Result<Result<(), String>, SqlFailure> {
    let old_key = old.name.to_ascii_lowercase();
    let new_key = profile.name.to_ascii_lowercase();
    let new_component = profile.vault.to_ascii_lowercase();
    let old_bound = binding_component_of(conn, &old_key)?;
    if let Some(bound) = old_bound {
        if new_key != old_key {
            return Ok(Err(format!("Server profile {:?} is bound to a vault and cannot be renamed to {:?}. {PERMANENT_REMEDY}", old.name, profile.name)));
        }
        if bound != new_component {
            return Ok(Err(format!(
                "{} {PERMANENT_REMEDY}",
                binding_mismatch(&profile.name, &new_component, &bound)
            )));
        }
    }
    if new_key != old_key {
        if let Some(bound) = binding_component_of(conn, &new_key)? {
            if bound != new_component {
                return Ok(Err(format!(
                    "{} Re-using server name {:?} requires vault component {bound:?}. \
                     {PERMANENT_REMEDY}",
                    binding_mismatch(&profile.name, &new_component, &bound),
                    profile.name
                )));
            }
        }
    }
    if let Some(owner) = binding_owner_of(conn, &new_component)? {
        if owner != new_key {
            return Ok(Err(format!(
                "{} {PERMANENT_REMEDY}",
                component_taken(&profile.name, &new_component, &owner)
            )));
        }
    }
    Ok(Ok(()))
}

pub(super) fn write_roster<'conn>(
    conn: &'conn Connection,
    servers: &Servers,
) -> Result<Option<ImportBudget<'conn>>, SqlFailure> {
    let mut budget = ImportBudget::new(conn)?;
    if write_roster_rows(conn, servers, &mut budget)? {
        Ok(Some(budget))
    } else {
        Ok(None)
    }
}

fn write_roster_rows(
    conn: &Connection,
    servers: &Servers,
    budget: &mut ImportBudget<'_>,
) -> Result<bool, SqlFailure> {
    let mut profile = conn.prepare("INSERT INTO server_profile
        (name_key, display_name, position, revision, transport, login_key, vault, members, plaintext)
        VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)")
        .map_err(|error| db_error(error, "preparing the server profile import"))?;
    let mut world = conn
        .prepare(
            "INSERT INTO server_world
        (profile, position, number, host, port, node_id, asset_host, asset_port)
        VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        )
        .map_err(|error| db_error(error, "preparing the server world import"))?;
    for (position, item) in servers.servers.iter().enumerate() {
        let key = item.name.to_ascii_lowercase();
        let login = serde_json::to_vec(&item.login_key)
            .map_err(|error| SqlFailure::refused(FailureReason::Schema, error.to_string()))?;
        // SQLITE_LIMIT_LENGTH already reserves 4096 bytes above DOCUMENT_MAX for
        // record headers and numeric fields. Refuse oversized content before binding.
        if key
            .len()
            .saturating_add(item.name.len())
            .saturating_add(login.len())
            .saturating_add(item.vault.len())
            > sql::DOCUMENT_MAX as usize
        {
            return Ok(false);
        }
        profile
            .execute(params![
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
            ])
            .map_err(|error| db_error(error, "importing a server profile"))?;
        if !budget.admits()? {
            return Ok(false);
        }
        if !write_profile_worlds(&mut world, &key, item, budget)? {
            return Ok(false);
        }
    }
    Ok(true)
}

fn write_profile_worlds(
    world: &mut rusqlite::Statement<'_>,
    key: &str,
    profile: &LaunchProfile,
    budget: &mut ImportBudget<'_>,
) -> Result<bool, SqlFailure> {
    for (position, item) in profile.worlds.iter().enumerate() {
        if key
            .len()
            .saturating_add(item.host.len())
            .saturating_add(item.asset_host.len())
            > sql::DOCUMENT_MAX as usize
        {
            return Ok(false);
        }
        world
            .execute(params![
                key,
                position as i64,
                item.number,
                item.host,
                item.port,
                item.node_id,
                item.asset_host,
                item.asset_port
            ])
            .map_err(|error| db_error(error, "importing a server world"))?;
        if !budget.admits()? {
            return Ok(false);
        }
    }
    Ok(true)
}
