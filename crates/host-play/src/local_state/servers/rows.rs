use std::sync::Arc;

use api::local_state::{FailureReason, StoreVersion};
use rusqlite::{params, Connection, OptionalExtension};

use super::super::sql::{self, SqlFailure};
use super::db_error;
use super::roster::ServerRoster;
use super::roster::DOMAIN;
use crate::servers::{LaunchProfile, LaunchTransport, LaunchWorld, LoginKey, Servers};

pub(super) fn read_version(conn: &Connection) -> Result<Option<StoreVersion>, SqlFailure> {
    let raw: Option<Vec<u8>> = conn
        .query_row(
            "SELECT version FROM domain_head WHERE domain = ?1",
            [DOMAIN],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| db_error(error, "reading the server roster version"))?;
    raw.map(|raw| decode_version(&raw)).transpose()
}

fn decode_version(raw: &[u8]) -> Result<StoreVersion, SqlFailure> {
    sql::decode_u64(raw)
        .map(StoreVersion::from_durable)
        .ok_or_else(|| {
            SqlFailure::refused(
                FailureReason::Schema,
                "The server roster version is invalid",
            )
        })
}

pub(super) fn binding_component_of(
    conn: &Connection,
    server_key: &str,
) -> Result<Option<String>, SqlFailure> {
    conn.query_row(
        "SELECT component FROM vault_binding WHERE server = ?1",
        params![server_key],
        |row| row.get(0),
    )
    .optional()
    .map_err(|error| db_error(error, "reading the server vault binding"))
}

pub(super) fn binding_owner_of(
    conn: &Connection,
    component_key: &str,
) -> Result<Option<String>, SqlFailure> {
    conn.query_row(
        "SELECT server FROM vault_binding WHERE component = ?1",
        params![component_key],
        |row| row.get(0),
    )
    .optional()
    .map_err(|error| db_error(error, "reading the vault component binding"))
}

pub(super) fn read_roster(
    conn: &Connection,
    version: StoreVersion,
) -> Result<ServerRoster, SqlFailure> {
    let mut servers = Servers {
        schema_version: 1,
        servers: Vec::new(),
    };
    let mut statement = conn
        .prepare(
            "SELECT display_name, revision, transport, login_key,
        vault, members, plaintext FROM server_profile ORDER BY position",
        )
        .map_err(|error| db_error(error, "preparing the server roster read"))?;
    let rows = statement
        .query_map([], server_profile_from_row)
        .map_err(|error| db_error(error, "reading the server roster"))?;
    for row in rows {
        servers
            .servers
            .push(row.map_err(|error| db_error(error, "decoding a server profile"))?);
    }
    let mut statement = conn
        .prepare(
            "SELECT p.position, w.number, w.host, w.port, w.node_id,
        w.asset_host, w.asset_port FROM server_world w JOIN server_profile p ON p.name_key=w.profile
        ORDER BY p.position, w.position",
        )
        .map_err(|error| db_error(error, "preparing the server worlds read"))?;
    let rows = statement
        .query_map([], server_world_from_row)
        .map_err(|error| db_error(error, "reading the server worlds"))?;
    for row in rows {
        let (position, world) = row.map_err(|error| db_error(error, "decoding a server world"))?;
        let profile = servers.servers.get_mut(position).ok_or_else(|| {
            SqlFailure::refused(FailureReason::Schema, "The server roster order is invalid")
        })?;
        profile.worlds.push(world);
    }
    servers
        .validate()
        .map_err(|error| SqlFailure::refused(FailureReason::Schema, error))?;
    Ok(ServerRoster {
        version,
        servers: Arc::new(servers),
    })
}

fn server_profile_from_row(row: &rusqlite::Row) -> rusqlite::Result<LaunchProfile> {
    let transport: String = row.get(2)?;
    let login: Vec<u8> = row.get(3)?;
    let login_key: LoginKey = serde_json::from_slice(&login).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(3, rusqlite::types::Type::Blob, Box::new(error))
    })?;
    Ok(LaunchProfile {
        name: row.get(0)?,
        revision: row.get(1)?,
        transport: if transport == "tcp" {
            LaunchTransport::Tcp
        } else {
            LaunchTransport::Wss
        },
        worlds: Vec::new(),
        login_key,
        vault: row.get(4)?,
        members: row.get(5)?,
        allow_plaintext_offhost: row.get(6)?,
    })
}

fn server_world_from_row(row: &rusqlite::Row) -> rusqlite::Result<(usize, LaunchWorld)> {
    Ok((
        row.get::<_, u32>(0)? as usize,
        LaunchWorld {
            number: row.get(1)?,
            host: row.get(2)?,
            port: row.get(3)?,
            node_id: row.get(4)?,
            asset_host: row.get(5)?,
            asset_port: row.get(6)?,
        },
    ))
}
